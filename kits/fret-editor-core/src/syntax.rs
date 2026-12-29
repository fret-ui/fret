//! Unified language provider and streaming line grammars.
use crate::{
    ChangeDesc, FoldRange, Rope, StyleClass,
    selection::{is_word_char, snap_grapheme_ceil_rope, snap_grapheme_floor_rope},
};
use std::{
    fmt,
    future::Future,
    ops::Range,
    pin::Pin,
    sync::{Arc, OnceLock, atomic::Ordering::Relaxed},
    task::{Context, Poll, Waker},
};
#[path = "syntax_stream.rs"]
mod stream;
use stream::{Bytes, Meter, complete};
/// Semantic classes available to a host palette.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum HighlightTokenKind {
    /// Language keyword.
    Keyword,
    /// At-prefixed directive.
    Directive,
    /// Type or component name.
    Type,
    /// Token schema path.
    TokenRef,
    /// Literal or formatted string.
    String,
    /// Number, dimension or hex color.
    Number,
    /// Line or block comment.
    Comment,
    /// Operator.
    Operator,
    /// Delimiter.
    Punctuation,
    /// Ordinary name.
    #[default]
    Identifier,
    /// Error annotation.
    DiagnosticError,
    /// Warning annotation.
    DiagnosticWarning,
}

use HighlightTokenKind as Kind;

/// A highlighted UTF-8 byte interval. Lexer callbacks emit line-relative
/// offsets and a published `SyntaxPassResult` uses document offsets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct HighlightSpan {
    /// Inclusive UTF-8 byte start.
    pub start: usize,
    /// Exclusive UTF-8 byte end.
    pub end: usize,
    /// Semantic token class.
    pub kind: HighlightTokenKind,
    /// Whether styling changes glyph metrics.
    pub style: StyleClass,
}

impl HighlightSpan {
    /// Constructs a paint-only highlight.
    #[inline]
    #[must_use]
    pub const fn new(start: usize, end: usize, kind: HighlightTokenKind) -> Self {
        Self {
            start,
            end,
            kind,
            style: StyleClass::PaintOnly,
        }
    }

    /// Returns the half-open byte range `self.start..self.end`.
    #[inline]
    #[must_use]
    pub const fn range(self) -> Range<usize> {
        self.start..self.end
    }

    /// Returns whether this span covers zero bytes.
    #[inline]
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }
}

/// Semantic category of a structurally extracted fold region.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FoldKind {
    /// Generic braced block (`{ ... }`).
    #[default]
    Block,
    /// Function, component, skin, struct, enum, trait, or impl definition.
    Function,
    /// Contiguous run of import/use statements.
    Imports,
    /// Multi-line block comment or consecutive line-comment run.
    Comment,
    /// Multi-line bracketed array/list (`[ ... ]`).
    Array,
}

/// A structural fold range paired with its semantic [`FoldKind`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct StructuralFold {
    /// Inclusive document line interval (`start_line` remains visible, `start_line+1..=end_line` hide).
    pub range: FoldRange,
    /// Semantic kind of this fold region.
    pub kind: FoldKind,
}

impl StructuralFold {
    /// Creates a structural fold descriptor.
    #[inline]
    #[must_use]
    pub const fn new(start_line: usize, end_line: usize, kind: FoldKind) -> Self {
        Self {
            range: FoldRange::new(start_line, end_line),
            kind,
        }
    }
}

/// Built-in zero-dependency languages bundled directly with `fret-editor-core`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BuiltInLanguage {
    /// `@fret(1)` declarative UI DSL (default WASM-lean backend).
    #[default]
    Fret,
    /// Rust source code.
    Rust,
    /// JSON structured data.
    Json,
    /// WGSL shader language.
    Wgsl,
    /// Plain unhighlighted text.
    PlainText,
}

impl BuiltInLanguage {
    /// Canonical lowercase identifier for this built-in language.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Fret => "fret",
            Self::Rust => "rust",
            Self::Json => "json",
            Self::Wgsl => "wgsl",
            Self::PlainText => "plaintext",
        }
    }

    /// Human-readable display label for status bars and language pickers.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Fret => "Fret",
            Self::Rust => "Rust",
            Self::Json => "JSON",
            Self::Wgsl => "WGSL",
            Self::PlainText => "Plain Text",
        }
    }

    /// Parses a language identifier or common file extension (case-insensitive).
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        let trimmed = id.trim().trim_start_matches('.');
        if trimmed.eq_ignore_ascii_case("fret") {
            Some(Self::Fret)
        } else if trimmed.eq_ignore_ascii_case("rust") || trimmed.eq_ignore_ascii_case("rs") {
            Some(Self::Rust)
        } else if trimmed.eq_ignore_ascii_case("json") || trimmed.eq_ignore_ascii_case("jsonc") {
            Some(Self::Json)
        } else if trimmed.eq_ignore_ascii_case("wgsl") || trimmed.eq_ignore_ascii_case("wesl") {
            Some(Self::Wgsl)
        } else if trimmed.eq_ignore_ascii_case("plaintext")
            || trimmed.eq_ignore_ascii_case("plain")
            || trimmed.eq_ignore_ascii_case("text")
            || trimmed.eq_ignore_ascii_case("txt")
        {
            Some(Self::PlainText)
        } else {
            None
        }
    }

    /// Instantiates a boxed [`SyntaxProvider`] for this built-in language.
    #[must_use]
    pub fn into_grammar(self) -> Box<dyn SyntaxProvider> {
        match self {
            Self::Fret => Box::new(FretGrammar),
            Self::Rust => Box::new(RustGrammar),
            Self::Json => Box::new(JsonGrammar),
            Self::Wgsl => Box::new(WgslGrammar),
            Self::PlainText => Box::new(PlainTextGrammar),
        }
    }
}

/// Resolves a built-in [`SyntaxProvider`] by language ID or extension, falling back to
/// [`PlainTextGrammar`] for unrecognized identifiers.
#[must_use]
pub fn grammar_for_language(id: &str) -> Box<dyn SyntaxProvider> {
    BuiltInLanguage::from_id(id)
        .unwrap_or(BuiltInLanguage::PlainText)
        .into_grammar()
}

/// Enclosing selection for the current document revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionExpansion {
    /// The syntax tree is unavailable or stale. Preserve all selections.
    Pending,
    /// No strictly larger syntax unit exists.
    Exhausted,
    /// The next enclosing syntax unit.
    Expanded(Range<usize>),
}

/// Mutable document-local state for a whole-document syntax provider.
/// A session belongs to one consumer. Edits may interrupt a yielded pass.
pub trait IncrementalSyntaxSession: fmt::Debug + Send {
    /// Rebase the previous tree and cancel any continuation for the old snapshot.
    fn notify_edit(&mut self, old_rope: &Rope, new_rope: &Rope, changes: &ChangeDesc);
    /// Advance work on the latest snapshot, publishing only complete results.
    fn step(&mut self, rope: &Rope, budget: StepBudget) -> StepResult<SyntaxPassResult>;
    /// Return the paired delimiter when known for this snapshot.
    fn matching_bracket(&self, _rope: &Rope, _byte: usize, _radius: usize) -> Option<usize> {
        None
    }
    /// Distinguishes pending syntax from a completed walk to the root.
    fn selection_expansion(&self, rope: &Rope, range: Range<usize>) -> SelectionExpansion {
        self.expand_selection(rope, range)
            .map_or(SelectionExpansion::Exhausted, SelectionExpansion::Expanded)
    }
    /// Return a strictly larger enclosing range when available.
    fn expand_selection(&self, _rope: &Rope, _range: Range<usize>) -> Option<Range<usize>> {
        None
    }
}

/// Pluggable syntax, structural folding, bracket matching, and selection-expansion grammar seam.
///
/// State `0` always represents the initial lexer state at line `0`. Two equal outgoing `u64`
/// state fingerprints must imply identical future tokenization so incremental re-highlighting
/// can halt immediately upon state convergence.
pub trait SyntaxProvider: fmt::Debug + Send + Sync {
    /// Opt into persistent whole-document parsing instead of streaming lines.
    fn create_session(&self) -> Option<Box<dyn IncrementalSyntaxSession>> {
        None
    }

    /// Stable lowercase identifier (e.g. `"fret"`, `"rust"`, `"json"`, `"wgsl"`, `"plaintext"`).
    fn id(&self) -> &'static str;

    /// Display name suitable for UI status bars and pickers.
    fn name(&self) -> &'static str;

    /// Optional single-line comment prefix used by toggle-comment commands.
    fn line_comment(&self) -> Option<&'static str> {
        Some("//")
    }

    /// Optional block comment delimiters `(open, close)`.
    fn block_comment(&self) -> Option<(&'static str, &'static str)> {
        Some(("/*", "*/"))
    }

    /// Structural delimiter pairs participating in bracket matching and selection expansion.
    fn bracket_pairs(&self) -> &'static [(char, char)] {
        &[('(', ')'), ('[', ']'), ('{', '}')]
    }

    /// Returns `true` when [`Self::tokenize_line`] never carries state across line breaks (always
    /// returning `0`), allowing large-document checkpointing to run in `O(1)`.
    fn is_stateless(&self) -> bool {
        false
    }

    /// Selects a built-in streaming lexer. Custom providers can instead implement
    /// `tokenize_line` for bounded fragments and carry their own lexical state.
    fn streaming_language(&self) -> Option<BuiltInLanguage> {
        None
    }

    /// Creates independent fold state for both direct extraction and sliced passes.
    fn fold_scanner(&self) -> Box<dyn FoldScanner> {
        Box::<LineGrammar>::default()
    }

    /// Tokenizes one logical line (without trailing line break), emitting line-relative
    /// [`HighlightSpan`]s and returning the outgoing incremental state fingerprint.
    fn tokenize_line(&self, line: &str, state: u64, emit: &mut dyn FnMut(HighlightSpan)) -> u64;

    /// Lexes a bounded UTF-8 fragment for custom providers. The offset is relative
    /// to the current logical line. Use `last` to distinguish a fragment edge
    /// from the end of the line. Emitted spans are fragment-relative.
    fn tokenize_fragment(
        &self,
        fragment: &str,
        _offset: usize,
        _last: bool,
        state: u64,
        emit: &mut dyn FnMut(HighlightSpan),
    ) -> u64 {
        self.tokenize_line(fragment, state, emit)
    }

    /// Finds the matching delimiter for the bracket at `byte` within `radius` bytes, ignoring
    /// delimiters inside comments and string literals produced by [`Self::tokenize_line`].
    fn matching_bracket(&self, rope: &Rope, byte: usize, radius: usize) -> Option<usize> {
        let mut scratch_text = String::new();
        let mut scratch_stack = Vec::new();
        grammar_matching_bracket(
            self,
            rope,
            BracketMatchQuery {
                byte,
                radius,
                allow_generic_angles: false,
                initial_state: 0,
            },
            &mut scratch_text,
            &mut scratch_stack,
        )
    }

    /// Expands `range` by one syntax-aware step (caret -> word/token -> inner string ->
    /// full string -> enclosing delimiter inner -> enclosing delimiter outer -> document).
    fn expand_selection(&self, rope: &Rope, range: Range<usize>) -> Range<usize> {
        default_expand_selection(self, rope, range, 0, 0)
    }

    /// Expands `range` by one syntax-aware step using trusted incoming lexical states for the
    /// selection's starting line and enclosing delimiter scan window.
    fn expand_selection_with_state(
        &self,
        rope: &Rope,
        range: Range<usize>,
        line_initial_state: u64,
        window_initial_state: u64,
    ) -> Range<usize> {
        if line_initial_state == 0 && window_initial_state == 0 {
            self.expand_selection(rope, range)
        } else {
            default_expand_selection(self, rope, range, line_initial_state, window_initial_state)
        }
    }
}

/// Reusable built-in delimiter scan buffers. Custom grammar matchers retain
/// their own matching semantics.
#[derive(Default)]
pub struct BracketScratch {
    text: String,
    stack: Vec<(char, usize)>,
}
impl fmt::Debug for BracketScratch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BracketScratch").finish_non_exhaustive()
    }
}
impl BracketScratch {
    /// Match at a source byte, keeping temporary storage across queries.
    pub fn find(
        &mut self,
        grammar: &dyn SyntaxProvider,
        rope: &Rope,
        byte: usize,
        radius: usize,
    ) -> Option<usize> {
        let Some(language) = grammar.streaming_language() else {
            return grammar.matching_bracket(rope, byte, radius);
        };
        grammar_matching_bracket(
            grammar,
            rope,
            BracketMatchQuery {
                byte,
                radius,
                allow_generic_angles: language == BuiltInLanguage::Fret,
                initial_state: 0,
            },
            &mut self.text,
            &mut self.stack,
        )
    }
}
/// Query parameters for reusable zero-allocation bracket matching.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BracketMatchQuery {
    pub(crate) byte: usize,
    pub(crate) radius: usize,
    pub(crate) allow_generic_angles: bool,
    pub(crate) initial_state: u64,
}

/// Reusable, zero-allocation-when-warmed bracket matcher usable on hot cursor-move paths.
pub(crate) fn grammar_matching_bracket<G: SyntaxProvider + ?Sized>(
    grammar: &G,
    rope: &Rope,
    query: BracketMatchQuery,
    scratch_text: &mut String,
    scratch_stack: &mut Vec<(char, usize)>,
) -> Option<usize> {
    let BracketMatchQuery {
        byte,
        radius,
        allow_generic_angles,
        initial_state,
    } = query;
    let ch = rope.char_at(byte)?;
    let pairs = grammar.bracket_pairs();
    let is_angle = allow_generic_angles && matches!(ch, '<' | '>');
    let is_known_pair = pairs.iter().any(|&(o, c)| ch == o || ch == c);
    if !is_known_pair && !is_angle {
        return None;
    }

    let raw_start = rope.snap_boundary_ceil(byte.saturating_sub(radius));
    // Snap window start back to its logical line start when nearby so strings/comments don't desync.
    let start_line = rope.byte_to_line(raw_start);
    let line_start = rope.line_start_byte(start_line).unwrap_or(raw_start);
    let start = if raw_start.saturating_sub(line_start) <= 4_096 {
        line_start
    } else {
        raw_start
    };
    let end = rope.snap_boundary_floor(
        byte.saturating_add(radius)
            .saturating_add(ch.len_utf8())
            .min(rope.len_bytes()),
    );
    if start >= end {
        return None;
    }
    scratch_text.clear();
    if let Ok(slice) = rope.slice(start..end) {
        slice.append_to(scratch_text);
    } else {
        return None;
    }
    scratch_stack.clear();

    let mut state = initial_state;
    let mut offset = start;
    for line in scratch_text.split_inclusive(['\r', '\n']) {
        let mut found = None;
        state = grammar.tokenize_line(line, state, &mut |span| {
            if found.is_some()
                || !matches!(span.kind, Kind::Punctuation | Kind::Operator)
                || span.is_empty()
            {
                return;
            }
            let Some(token_slice) = line.get(span.range()) else {
                return;
            };
            for (rel, c) in token_slice.char_indices() {
                let pos = offset + span.start + rel;
                let angle_char = matches!(c, '<' | '>');
                if angle_char != is_angle {
                    continue;
                }
                if is_angle {
                    let abs_local = span.start + rel;
                    if c == '<' && !crate::syntax::is_generic_angle_open(line, abs_local) {
                        continue;
                    }
                    if line.as_bytes().get(abs_local + 1) == Some(&b'=')
                        || (c == '>' && line[..abs_local].ends_with(['-', '=']))
                    {
                        continue;
                    }
                    if c == '<' {
                        scratch_stack.push(('>', pos));
                    } else if let Some((expected, open)) = scratch_stack.pop() {
                        if expected != '>' {
                            scratch_stack.clear();
                        } else if pos == byte {
                            found = Some(open);
                            return;
                        } else if open == byte {
                            found = Some(pos);
                            return;
                        }
                    }
                    continue;
                }

                if let Some(&(_, close)) = pairs.iter().find(|&&(open, _)| open == c) {
                    scratch_stack.push((close, pos));
                } else if pairs.iter().any(|&(_, close)| close == c)
                    && let Some((expected, open)) = scratch_stack.pop()
                {
                    if c != expected {
                        scratch_stack.clear();
                    } else if pos == byte {
                        found = Some(open);
                        return;
                    } else if open == byte {
                        found = Some(pos);
                        return;
                    }
                }
            }
        });
        if found.is_some() {
            return found;
        }
        offset += line.len();
    }
    None
}

/// Direct extraction uses the same document session or line scanner as `SyntaxStepper`.
pub trait SyntaxFolds: SyntaxProvider {
    /// Extracts structural folds with semantic [`FoldKind`]s over the half-open line interval
    /// `lines` starting from an explicit incoming lexical `initial_state`, without flattening
    /// `rope`.
    fn extract_structural_folds_with_state(
        &self,
        rope: &Rope,
        lines: Range<usize>,
        initial_state: u64,
    ) -> Vec<StructuralFold> {
        default_extract_structural_folds(self, rope, lines, initial_state)
    }

    /// Extracts structural folds with semantic [`FoldKind`]s over the half-open line interval
    /// `lines` without flattening the backing [`Rope`].
    fn extract_structural_folds_in_lines(
        &self,
        rope: &Rope,
        lines: Range<usize>,
    ) -> Vec<StructuralFold> {
        self.extract_structural_folds_with_state(rope, lines, 0)
    }

    /// Extracts all structural [`FoldRange`]s across the document without flattening `rope`.
    fn extract_folds(&self, rope: &Rope) -> Vec<FoldRange> {
        self.extract_structural_folds_with_state(rope, 0..rope.line_count(), 0)
            .into_iter()
            .map(|fold| fold.range)
            .collect()
    }
}
impl<T: SyntaxProvider + ?Sized> SyntaxFolds for T {}

/// Streams logical lines without flattening `rope` to extract braced blocks, array blocks,
/// multi-line comments, and contiguous import/use runs without emitting crossing folds.
fn default_extract_structural_folds<G: SyntaxProvider + ?Sized>(
    grammar: &G,
    rope: &Rope,
    lines: Range<usize>,
    initial_state: u64,
) -> Vec<StructuralFold> {
    let meter = Meter::default();
    meter.reset(StepBudget::UNLIMITED);
    let result = complete(scan_pass(
        rope,
        grammar,
        lines,
        initial_state,
        &meter,
        false,
        None,
    ));
    Arc::unwrap_or_clone(result.folds)
}
#[path = "syntax_folds.rs"]
mod folds;
pub use folds::*;
#[path = "syntax_spans.rs"]
mod spans;
use spans::Tokens;
fn classify_block_header(trimmed: &str) -> FoldKind {
    for kw in [
        "fn ",
        "pub fn ",
        "pub(crate) fn ",
        "async fn ",
        "pub async fn ",
        "component ",
        "skin ",
        "theme ",
        "tokens ",
        "struct ",
        "pub struct ",
        "enum ",
        "pub enum ",
        "impl ",
        "impl<",
        "trait ",
        "pub trait ",
        "mod ",
        "pub mod ",
        "keyframes ",
        "choreography ",
    ] {
        if trimmed.starts_with(kw) {
            return FoldKind::Function;
        }
    }
    FoldKind::Block
}

/// Syntax-aware incremental selection expansion (`caret -> token -> string inner -> string ->
/// enclosing delimiter inner/outer -> line -> document`) bounded around `range`.
pub(crate) fn default_expand_selection<G: SyntaxProvider + ?Sized>(
    grammar: &G,
    rope: &Rope,
    range: Range<usize>,
    line_initial_state: u64,
    window_initial_state: u64,
) -> Range<usize> {
    let doc_len = rope.len_bytes();
    if doc_len == 0 {
        return 0..0;
    }
    let from = snap_grapheme_floor_rope(rope, range.start.min(doc_len));
    let to = snap_grapheme_ceil_rope(rope, range.end.min(doc_len)).max(from);
    let current = from..to;
    if current == (0..doc_len) {
        return current;
    }

    let mut candidates: Vec<Range<usize>> = Vec::new();
    let mut push_strict_superset = |cand: Range<usize>| {
        let cand =
            snap_grapheme_floor_rope(rope, cand.start)..snap_grapheme_ceil_rope(rope, cand.end);
        if cand.start <= current.start
            && cand.end >= current.end
            && (cand.start < current.start || cand.end > current.end)
            && cand.start < cand.end
        {
            candidates.push(cand);
        }
    };

    // 1. Token / word / string candidates on the line containing `current.start`.
    let start_line = rope.byte_to_line(current.start);
    let end_line = rope.byte_to_line(current.end.saturating_sub(usize::from(!current.is_empty())));
    if start_line == end_line
        && let Some(line_range) = rope.line_content_range(start_line)
        && let Some(line_text) = rope.line_text(start_line)
    {
        let mut saw_token = false;
        grammar.tokenize_line(&line_text, line_initial_state, &mut |span| {
            let Some(slice) = line_text.get(span.range()) else {
                return;
            };
            let abs_start = line_range.start + span.start;
            let abs_end = line_range.start + span.end;
            if abs_start <= current.start && current.end <= abs_end {
                saw_token = true;
                if span.kind == Kind::String
                    && span.end.saturating_sub(span.start) >= 2
                    && ((slice.starts_with('"') && slice.ends_with('"'))
                        || (slice.starts_with('\'') && slice.ends_with('\'')))
                    && line_text.is_char_boundary(span.start + 1)
                    && line_text.is_char_boundary(span.end - 1)
                {
                    push_strict_superset((abs_start + 1)..(abs_end - 1));
                }
                push_strict_superset(abs_start..abs_end);
            }
        });

        // Word fallback (essential for PlainTextGrammar and prose inside comments/strings).
        if !saw_token || current.is_empty() {
            let rel = current.start.saturating_sub(line_range.start);
            if let Some(word) = word_range_around(&line_text, rel) {
                push_strict_superset(
                    (line_range.start + word.start)..(line_range.start + word.end),
                );
            }
        }

        // Trimmed line content and full line content.
        let trimmed_start = line_text.len() - line_text.trim_start_matches([' ', '\t']).len();
        let trimmed_end = line_text.trim_end_matches([' ', '\t']).len();
        if trimmed_start < trimmed_end {
            push_strict_superset(
                (line_range.start + trimmed_start)..(line_range.start + trimmed_end),
            );
        }
        push_strict_superset(line_range);
    }

    // 2. Enclosing balanced delimiter pairs `( )`, `[ ]`, `{ }` within a 64 KiB window.
    let pairs = grammar.bracket_pairs();
    if !pairs.is_empty() {
        const WINDOW_RADIUS: usize = 32 * 1024;
        let raw_win_start = rope.snap_boundary_ceil(current.start.saturating_sub(WINDOW_RADIUS));
        let win_start_line = rope.byte_to_line(raw_win_start);
        let win_line_start = rope
            .line_start_byte(win_start_line)
            .unwrap_or(raw_win_start);
        let win_start = if raw_win_start.saturating_sub(win_line_start) <= 4_096 {
            win_line_start
        } else {
            raw_win_start
        };
        let win_end =
            rope.snap_boundary_floor(current.end.saturating_add(WINDOW_RADIUS).min(doc_len));
        if let Ok(slice) = rope.slice(win_start..win_end) {
            let mut text = String::new();
            slice.append_to(&mut text);
            let mut stack: Vec<(char, usize, usize)> = Vec::new();
            let mut state = if win_start_line == start_line {
                line_initial_state
            } else {
                window_initial_state
            };
            let mut offset = win_start;
            for line in text.split_inclusive(['\r', '\n']) {
                state = grammar.tokenize_line(line, state, &mut |span| {
                    if !matches!(span.kind, Kind::Punctuation | Kind::Operator) {
                        return;
                    }
                    let Some(tok) = line.get(span.range()) else {
                        return;
                    };
                    for (rel, ch) in tok.char_indices() {
                        let pos = offset + span.start + rel;
                        if let Some(&(_, close)) = pairs.iter().find(|&&(o, _)| o == ch) {
                            stack.push((close, pos, pos + ch.len_utf8()));
                        } else if pairs.iter().any(|&(_, c)| c == ch)
                            && let Some((expected, open_pos, inner_start)) = stack.pop()
                        {
                            if expected != ch {
                                stack.clear();
                                continue;
                            }
                            let inner_end = pos;
                            let outer_end = pos + ch.len_utf8();
                            if inner_start <= inner_end {
                                push_strict_superset(inner_start..inner_end);
                            }
                            push_strict_superset(open_pos..outer_end);
                        }
                    }
                });
                offset += line.len();
            }
        }
    }

    // 3. Full document fallback.
    push_strict_superset(0..doc_len);

    // Choose the tightest strict superset (smallest span length, tie-breaking by innermost start).
    candidates
        .into_iter()
        .min_by_key(|r| (r.end - r.start, usize::MAX - r.start))
        .unwrap_or(0..doc_len)
}

fn word_range_around(line: &str, rel_byte: usize) -> Option<Range<usize>> {
    if line.is_empty() {
        return None;
    }
    let pos = rel_byte.min(line.len());
    let probe = if let Some(ch) = line.get(pos..).and_then(|s| s.chars().next())
        && is_word_char(ch)
    {
        pos
    } else if let Some((idx, ch)) = line.get(..pos).and_then(|s| s.char_indices().next_back())
        && is_word_char(ch)
    {
        idx
    } else {
        return None;
    };
    let start = line[..probe]
        .char_indices()
        .rev()
        .take_while(|&(_, c)| is_word_char(c))
        .last()
        .map_or(probe, |(i, _)| i);
    let end = probe
        + line[probe..]
            .char_indices()
            .take_while(|&(_, c)| is_word_char(c))
            .last()
            .map_or(0, |(i, c)| i + c.len_utf8());
    (start < end).then_some(start..end)
}

// ============================================================================
// 1. FretGrammar — Default zero-dependency @fret(1) grammar
// ============================================================================

/// Default zero-dependency `@fret(1)` language grammar using the built-in lexer.
#[derive(Debug, Default, Clone, Copy)]
pub struct FretGrammar;

impl SyntaxProvider for FretGrammar {
    fn streaming_language(&self) -> Option<BuiltInLanguage> {
        Some(BuiltInLanguage::Fret)
    }

    fn id(&self) -> &'static str {
        "fret"
    }

    fn name(&self) -> &'static str {
        "Fret"
    }

    fn tokenize_line(&self, line: &str, state: u64, emit: &mut dyn FnMut(HighlightSpan)) -> u64 {
        tokenize_fret(line, state, &mut |range, kind| {
            emit(HighlightSpan::new(range.start, range.end, kind));
        })
    }

    fn matching_bracket(&self, rope: &Rope, byte: usize, radius: usize) -> Option<usize> {
        let mut scratch_text = String::new();
        let mut scratch_stack = Vec::new();
        grammar_matching_bracket(
            self,
            rope,
            BracketMatchQuery {
                byte,
                radius,
                allow_generic_angles: true,
                initial_state: 0,
            },
            &mut scratch_text,
            &mut scratch_stack,
        )
    }
}

// ============================================================================
// 2. RustGrammar — Built-in zero-dependency streaming Rust lexer
// ============================================================================

const RUST_RAW_STRING: u64 = 1 << 63;
const RUST_MULTILINE_STRING: u64 = 1 << 62;

/// Built-in zero-dependency streaming grammar for Rust source files.
#[derive(Debug, Default, Clone, Copy)]
pub struct RustGrammar;

impl SyntaxProvider for RustGrammar {
    fn streaming_language(&self) -> Option<BuiltInLanguage> {
        Some(BuiltInLanguage::Rust)
    }

    fn id(&self) -> &'static str {
        "rust"
    }

    fn name(&self) -> &'static str {
        "Rust"
    }

    fn tokenize_line(&self, line: &str, state: u64, emit: &mut dyn FnMut(HighlightSpan)) -> u64 {
        complete(lex_rust(Bytes::flat(line), state, emit))
    }
}
async fn lex_rust(b: Bytes<'_>, mut state: u64, mut emit: impl FnMut(HighlightSpan)) -> u64 {
    let mut i = 0usize;
    while i < b.len() {
        b.visit(i).await;
        let start = i;
        let rest = b.tail(i);

        // Active multi-line raw string `r#*"..."#*`
        if state >= RUST_RAW_STRING {
            let hashes = (state - RUST_RAW_STRING) as usize;
            while i < b.len() {
                b.visit(i).await;
                i += 1;
                if b[i - 1] == b'"' && hashes <= b.len() - i && b.tail(i).hashes(hashes).await {
                    i += hashes;
                    state = 0;
                    break;
                }
            }
            emit(HighlightSpan::new(start, i, Kind::String));
            continue;
        }

        // Active multi-line normal string `"..."`
        if state == RUST_MULTILINE_STRING {
            while i < b.len() {
                b.visit(i).await;
                let ch = b[i];
                i += 1;
                if ch == b'\\' && i < b.len() {
                    i += 1;
                } else if ch == b'"' {
                    state = 0;
                    break;
                }
            }
            emit(HighlightSpan::new(start, i, Kind::String));
            continue;
        }

        // Active nested block comment `/* ... */`
        if state > 0 {
            while i < b.len() {
                b.visit(i).await;
                if b.tail(i).starts_with(b"/*") {
                    state += 1;
                    i += 2;
                } else if b.tail(i).starts_with(b"*/") {
                    state -= 1;
                    i += 2;
                    if state == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            emit(HighlightSpan::new(start, i, Kind::Comment));
            continue;
        }

        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // Comments
        if rest.starts_with(b"//") {
            i = b.len();
            emit(HighlightSpan::new(start, i, Kind::Comment));
            continue;
        }
        if rest.starts_with(b"/*") {
            state = 1;
            i += 2;
            while i < b.len() {
                b.visit(i).await;
                if b.tail(i).starts_with(b"/*") {
                    state += 1;
                    i += 2;
                } else if b.tail(i).starts_with(b"*/") {
                    state -= 1;
                    i += 2;
                    if state == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            emit(HighlightSpan::new(start, i, Kind::Comment));
            continue;
        }

        // Attributes `#[...]` / `#![...]`
        if c == b'#' && (rest.starts_with(b"#[") || rest.starts_with(b"#![")) {
            i += if rest.starts_with(b"#![") { 3 } else { 2 };
            let mut depth = 1usize;
            while i < b.len() && depth > 0 {
                b.visit(i).await;
                match b[i] {
                    b'[' => depth += 1,
                    b']' => depth -= 1,
                    b'"' => {
                        i += 1;
                        while i < b.len() {
                            b.visit(i).await;
                            if b[i] == b'\\' && i + 1 < b.len() {
                                i += 2;
                            } else if b[i] == b'"' {
                                break;
                            } else {
                                i += 1;
                            }
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            emit(HighlightSpan::new(start, i.min(b.len()), Kind::Directive));
            continue;
        }

        // Raw strings: `r"..."`, `r#"..."#`, `br#"..."#`, `cr#"..."#`
        if let Some((prefix_len, hashes)) = rust_raw_string_prefix(rest).await {
            i += prefix_len;
            state = RUST_RAW_STRING + hashes as u64;
            while i < b.len() {
                b.visit(i).await;
                i += 1;
                if b[i - 1] == b'"' && hashes <= b.len() - i && b.tail(i).hashes(hashes).await {
                    i += hashes;
                    state = 0;
                    break;
                }
            }
            emit(HighlightSpan::new(start, i, Kind::String));
            continue;
        }

        // Byte/C/normal strings: `"..."`, `b"..."`, `c"..."`
        if c == b'"' || ((c == b'b' || c == b'c') && b.get(i + 1) == Some(&b'"')) {
            i += if c == b'"' { 1 } else { 2 };
            let mut closed = false;
            while i < b.len() {
                b.visit(i).await;
                let ch = b[i];
                i += 1;
                if ch == b'\\' && i < b.len() {
                    i += 1;
                } else if ch == b'"' {
                    closed = true;
                    break;
                }
            }
            if !closed {
                state = RUST_MULTILINE_STRING;
            }
            emit(HighlightSpan::new(start, i, Kind::String));
            continue;
        }

        // Byte char literal `b'x'` (advance full UTF-8 scalars; never split multi-byte chars!).
        if c == b'b' && b.get(i + 1) == Some(&b'\'') {
            i += 2;
            let mut valid_byte_char = true;
            if i < b.len() && b[i] == b'\\' {
                i += 1;
                while i < b.len() && b[i] != b'\'' {
                    b.visit(i).await;
                    let ch_len = b.char_at(i).map_or(1, char::len_utf8);
                    if ch_len > 1 {
                        valid_byte_char = false;
                    }
                    i += ch_len;
                }
            } else if let Some(ch) = b.char_at(i) {
                if !ch.is_ascii() || ch == '\'' {
                    valid_byte_char = false;
                }
                i += ch.len_utf8();
            } else {
                valid_byte_char = false;
            }
            if i < b.len() && b[i] == b'\'' {
                i += 1;
            } else {
                valid_byte_char = false;
            }
            let kind = if valid_byte_char {
                Kind::String
            } else {
                Kind::DiagnosticError
            };
            emit(HighlightSpan::new(start, i, kind));
            continue;
        }

        // Char literal vs lifetime (`'a`, `'static`)
        if c == b'\'' {
            if let Some(end) = rust_char_literal_end(b, i).await {
                i = end;
                emit(HighlightSpan::new(start, i, Kind::String));
            } else if b
                .get(i + 1)
                .is_some_and(|&x| x.is_ascii_alphabetic() || x == b'_')
            {
                i += 2;
                while i < b.len() && is_ascii_ident(b[i]) {
                    b.visit(i).await;
                    i += 1;
                }
                emit(HighlightSpan::new(start, i, Kind::Directive));
            } else {
                i += 1;
                emit(HighlightSpan::new(start, i, Kind::Punctuation));
            }
            continue;
        }

        // Numbers
        if c.is_ascii_digit() {
            scan_rust_number(b, &mut i).await;
            emit(HighlightSpan::new(start, i, Kind::Number));
            continue;
        }

        // Identifiers, keywords, built-in types, macros
        if is_ascii_ident_start(c) {
            i += 1;
            while i < b.len() && is_ascii_ident(b[i]) {
                b.visit(i).await;
                i += 1;
            }
            let word = &*b.word(start..i);
            let kind = if b.get(i) == Some(&b'!') && b.get(i + 1) != Some(&b'=') {
                i += 1;
                Kind::Directive
            } else if is_rust_keyword(word) {
                Kind::Keyword
            } else if is_rust_builtin_type(word) || c.is_ascii_uppercase() {
                Kind::Type
            } else {
                Kind::Identifier
            };
            emit(HighlightSpan::new(start, i, kind));
            continue;
        }

        // Punctuation / operators / non-ASCII
        i += 1;
        while !b.is_char_boundary(i) {
            b.visit(i).await;
            i += 1;
        }
        let kind = if b"{}[](),.:;".contains(&c) {
            Kind::Punctuation
        } else {
            Kind::Operator
        };
        emit(HighlightSpan::new(start, i, kind));
    }
    state
}

async fn rust_raw_string_prefix(rest: Bytes<'_>) -> Option<(usize, usize)> {
    let lead = if rest.starts_with(b"br") || rest.starts_with(b"cr") {
        2
    } else if rest.starts_with(b"r") {
        1
    } else {
        return None;
    };
    let mut i = lead;
    while i - lead < 256 && rest.get(i) == Some(&b'#') {
        rest.visit(i).await;
        i += 1;
    }
    (i - lead <= 255 && rest.get(i) == Some(&b'"')).then_some((i + 1, i - lead))
}
async fn rust_char_literal_end(b: Bytes<'_>, start: usize) -> Option<usize> {
    let ch = b.char_at(start + 1)?;
    let mut i = start + 1 + ch.len_utf8();
    if ch == '\\' {
        let escape = b.char_at(i)?;
        i += escape.len_utf8();
        while let Some(&c) = b.get(i) {
            b.visit(i).await;
            if c == b'\'' {
                return Some(i + 1);
            }
            if (escape == 'u' && c.is_ascii_whitespace()) || (escape != 'u' && i - start > 5) {
                return None;
            }
            i += 1;
        }
        None
    } else {
        (ch != '\'' && b.get(i) == Some(&b'\'')).then_some(i + 1)
    }
}

async fn scan_rust_number(b: Bytes<'_>, i: &mut usize) {
    if b.tail(*i).starts_with(b"0x")
        || b.tail(*i).starts_with(b"0X")
        || b.tail(*i).starts_with(b"0b")
        || b.tail(*i).starts_with(b"0B")
        || b.tail(*i).starts_with(b"0o")
        || b.tail(*i).starts_with(b"0O")
    {
        *i += 2;
        while *i < b.len() && (b[*i].is_ascii_hexdigit() || b[*i] == b'_') {
            b.visit(*i).await;
            *i += 1;
        }
    } else {
        while *i < b.len() && (b[*i].is_ascii_digit() || b[*i] == b'_') {
            b.visit(*i).await;
            *i += 1;
        }
        if b.get(*i) == Some(&b'.') && b.get(*i + 1).is_some_and(u8::is_ascii_digit) {
            *i += 1;
            while *i < b.len() && (b[*i].is_ascii_digit() || b[*i] == b'_') {
                b.visit(*i).await;
                *i += 1;
            }
        }
        if matches!(b.get(*i), Some(b'e' | b'E')) {
            let mut j = *i + 1;
            if matches!(b.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if b.get(j).is_some_and(u8::is_ascii_digit) {
                *i = j;
                while *i < b.len() && (b[*i].is_ascii_digit() || b[*i] == b'_') {
                    b.visit(*i).await;
                    *i += 1;
                }
            }
        }
    }
    while *i < b.len() && is_ascii_ident(b[*i]) {
        b.visit(*i).await;
        *i += 1;
    }
}

fn is_rust_keyword(s: &str) -> bool {
    matches!(
        s,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "union"
            | "unsafe"
            | "use"
            | "where"
            | "while"
    )
}

fn is_rust_builtin_type(s: &str) -> bool {
    matches!(
        s,
        "Self"
            | "bool"
            | "char"
            | "str"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
    )
}

// ============================================================================
// 3. JsonGrammar — Built-in zero-dependency streaming JSON lexer
// ============================================================================

/// Built-in zero-dependency streaming grammar for JSON documents.
#[derive(Debug, Default, Clone, Copy)]
pub struct JsonGrammar;

impl SyntaxProvider for JsonGrammar {
    fn streaming_language(&self) -> Option<BuiltInLanguage> {
        Some(BuiltInLanguage::Json)
    }

    fn id(&self) -> &'static str {
        "json"
    }

    fn name(&self) -> &'static str {
        "JSON"
    }

    fn line_comment(&self) -> Option<&'static str> {
        None
    }

    fn block_comment(&self) -> Option<(&'static str, &'static str)> {
        None
    }

    fn bracket_pairs(&self) -> &'static [(char, char)] {
        &[('[', ']'), ('{', '}')]
    }

    fn is_stateless(&self) -> bool {
        true
    }

    fn tokenize_line(&self, line: &str, state: u64, emit: &mut dyn FnMut(HighlightSpan)) -> u64 {
        complete(lex_json(Bytes::flat(line), state, emit))
    }
}
async fn lex_json(b: Bytes<'_>, _state: u64, mut emit: impl FnMut(HighlightSpan)) -> u64 {
    let mut i = 0usize;
    while i < b.len() {
        b.visit(i).await;
        let start = i;
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'"' {
            i += 1;
            let mut closed = false;
            while i < b.len() {
                b.visit(i).await;
                let ch = b[i];
                i += 1;
                if ch == b'\\' && i < b.len() {
                    i += 1;
                } else if ch == b'"' {
                    closed = true;
                    break;
                }
            }
            let mut look = i;
            while look < b.len() && b[look].is_ascii_whitespace() {
                b.visit(look).await;
                look += 1;
            }
            let kind = if !closed {
                Kind::DiagnosticError
            } else if b.get(look) == Some(&b':') {
                Kind::TokenRef
            } else {
                Kind::String
            };
            emit(HighlightSpan::new(start, i, kind));
            continue;
        }
        if c == b'-' || c.is_ascii_digit() {
            if c == b'-' {
                i += 1;
            }
            let digits_start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                b.visit(i).await;
                i += 1;
            }
            if i == digits_start {
                emit(HighlightSpan::new(start, i, Kind::DiagnosticError));
                continue;
            }
            if b.get(i) == Some(&b'.') {
                i += 1;
                while i < b.len() && b[i].is_ascii_digit() {
                    b.visit(i).await;
                    i += 1;
                }
            }
            if matches!(b.get(i), Some(b'e' | b'E')) {
                i += 1;
                if matches!(b.get(i), Some(b'+' | b'-')) {
                    i += 1;
                }
                while i < b.len() && b[i].is_ascii_digit() {
                    b.visit(i).await;
                    i += 1;
                }
            }
            emit(HighlightSpan::new(start, i, Kind::Number));
            continue;
        }
        if c.is_ascii_alphabetic() {
            i += 1;
            while i < b.len() && b[i].is_ascii_alphabetic() {
                b.visit(i).await;
                i += 1;
            }
            let kind = match &*b.word(start..i) {
                "true" | "false" | "null" => Kind::Keyword,
                _ => Kind::DiagnosticError,
            };
            emit(HighlightSpan::new(start, i, kind));
            continue;
        }
        if b"{}[]:,".contains(&c) {
            i += 1;
            emit(HighlightSpan::new(start, i, Kind::Punctuation));
            continue;
        }
        i += 1;
        while !b.is_char_boundary(i) {
            b.visit(i).await;
            i += 1;
        }
        emit(HighlightSpan::new(start, i, Kind::DiagnosticError));
    }
    0
}

// ============================================================================
// 4. WgslGrammar — Built-in zero-dependency streaming WGSL shader lexer
// ============================================================================

/// Built-in zero-dependency streaming grammar for WGSL shader modules.
#[derive(Debug, Default, Clone, Copy)]
pub struct WgslGrammar;

impl SyntaxProvider for WgslGrammar {
    fn streaming_language(&self) -> Option<BuiltInLanguage> {
        Some(BuiltInLanguage::Wgsl)
    }

    fn id(&self) -> &'static str {
        "wgsl"
    }

    fn name(&self) -> &'static str {
        "WGSL"
    }

    fn tokenize_line(&self, line: &str, state: u64, emit: &mut dyn FnMut(HighlightSpan)) -> u64 {
        complete(lex_wgsl(Bytes::flat(line), state, emit))
    }
}
async fn lex_wgsl(b: Bytes<'_>, mut state: u64, mut emit: impl FnMut(HighlightSpan)) -> u64 {
    let mut i = 0usize;
    while i < b.len() {
        b.visit(i).await;
        let start = i;
        let rest = b.tail(i);

        if state > 0 {
            while i < b.len() {
                b.visit(i).await;
                if b.tail(i).starts_with(b"/*") {
                    state += 1;
                    i += 2;
                } else if b.tail(i).starts_with(b"*/") {
                    state -= 1;
                    i += 2;
                    if state == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            emit(HighlightSpan::new(start, i, Kind::Comment));
            continue;
        }

        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if rest.starts_with(b"//") {
            i = b.len();
            emit(HighlightSpan::new(start, i, Kind::Comment));
            continue;
        }
        if rest.starts_with(b"/*") {
            state = 1;
            i += 2;
            while i < b.len() {
                b.visit(i).await;
                if b.tail(i).starts_with(b"/*") {
                    state += 1;
                    i += 2;
                } else if b.tail(i).starts_with(b"*/") {
                    state -= 1;
                    i += 2;
                    if state == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            emit(HighlightSpan::new(start, i, Kind::Comment));
            continue;
        }
        if c == b'@' {
            i += 1;
            while i < b.len() && is_ascii_ident(b[i]) {
                b.visit(i).await;
                i += 1;
            }
            emit(HighlightSpan::new(start, i, Kind::Directive));
            continue;
        }
        if c.is_ascii_digit() {
            scan_rust_number(b, &mut i).await;
            emit(HighlightSpan::new(start, i, Kind::Number));
            continue;
        }
        if is_ascii_ident_start(c) {
            i += 1;
            while i < b.len() && is_ascii_ident(b[i]) {
                b.visit(i).await;
                i += 1;
            }
            let word = &*b.word(start..i);
            let kind = if is_wgsl_keyword(word) {
                Kind::Keyword
            } else if is_wgsl_type(word) || c.is_ascii_uppercase() {
                Kind::Type
            } else {
                Kind::Identifier
            };
            emit(HighlightSpan::new(start, i, kind));
            continue;
        }
        i += 1;
        while !b.is_char_boundary(i) {
            b.visit(i).await;
            i += 1;
        }
        let kind = if b"{}[](),.:;".contains(&c) {
            Kind::Punctuation
        } else {
            Kind::Operator
        };
        emit(HighlightSpan::new(start, i, kind));
    }
    state
}

fn is_wgsl_keyword(s: &str) -> bool {
    matches!(
        s,
        "alias"
            | "break"
            | "case"
            | "const"
            | "const_assert"
            | "continue"
            | "continuing"
            | "default"
            | "diagnostic"
            | "discard"
            | "else"
            | "enable"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "let"
            | "loop"
            | "override"
            | "requires"
            | "return"
            | "struct"
            | "switch"
            | "true"
            | "var"
            | "while"
    )
}

fn is_wgsl_type(s: &str) -> bool {
    matches!(
        s,
        "bool"
            | "f16"
            | "f32"
            | "i32"
            | "u32"
            | "vec2"
            | "vec3"
            | "vec4"
            | "vec2f"
            | "vec3f"
            | "vec4f"
            | "vec2h"
            | "vec3h"
            | "vec4h"
            | "vec2i"
            | "vec3i"
            | "vec4i"
            | "vec2u"
            | "vec3u"
            | "vec4u"
            | "mat2x2"
            | "mat2x3"
            | "mat2x4"
            | "mat3x2"
            | "mat3x3"
            | "mat3x4"
            | "mat4x2"
            | "mat4x3"
            | "mat4x4"
            | "mat2x2f"
            | "mat3x3f"
            | "mat4x4f"
            | "array"
            | "atomic"
            | "ptr"
            | "sampler"
            | "sampler_comparison"
            | "texture_1d"
            | "texture_2d"
            | "texture_2d_array"
            | "texture_3d"
            | "texture_cube"
            | "texture_cube_array"
            | "texture_multisampled_2d"
            | "texture_depth_2d"
            | "texture_depth_2d_array"
            | "texture_depth_cube"
            | "texture_depth_cube_array"
            | "texture_depth_multisampled_2d"
            | "texture_storage_1d"
            | "texture_storage_2d"
            | "texture_storage_2d_array"
            | "texture_storage_3d"
            | "texture_external"
            | "uniform"
            | "storage"
            | "workgroup"
            | "private"
            | "function"
            | "read"
            | "write"
            | "read_write"
    )
}

// ============================================================================
// 5. PlainTextGrammar — Zero-overhead plain text pass-through
// ============================================================================

/// Plain-text grammar that emits zero syntax tokens and performs word/line/document selection.
#[derive(Debug, Default, Clone, Copy)]
pub struct PlainTextGrammar;

impl SyntaxProvider for PlainTextGrammar {
    fn streaming_language(&self) -> Option<BuiltInLanguage> {
        Some(BuiltInLanguage::PlainText)
    }

    fn id(&self) -> &'static str {
        "plaintext"
    }

    fn name(&self) -> &'static str {
        "Plain Text"
    }

    fn line_comment(&self) -> Option<&'static str> {
        None
    }

    fn block_comment(&self) -> Option<(&'static str, &'static str)> {
        None
    }

    fn bracket_pairs(&self) -> &'static [(char, char)] {
        &[]
    }

    fn is_stateless(&self) -> bool {
        true
    }

    fn tokenize_line(&self, _line: &str, _state: u64, _emit: &mut dyn FnMut(HighlightSpan)) -> u64 {
        0
    }
}

#[inline]
fn is_ascii_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

#[inline]
fn is_ascii_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

const RAW: u64 = 1 << 63;

fn name(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn keyword(s: &str) -> bool {
    matches!(
        s,
        "true"
            | "false"
            | "null"
            | "let"
            | "if"
            | "else"
            | "match"
            | "for"
            | "in"
            | "when"
            | "as"
            | "part"
            | "export"
            | "override"
            | "slot"
            | "fill"
            | "on"
            | "set"
            | "emit"
            | "provide"
            | "consume"
            | "command_context"
            | "import"
            | "from"
            | "enum"
            | "struct"
            | "type"
            | "const"
            | "context"
            | "fn"
            | "tokens"
            | "theme"
            | "extern"
            | "action"
            | "bus"
            | "state"
            | "state_scope"
            | "computed"
            | "skin"
            | "component"
            | "keyframes"
            | "choreography"
            | "wraps"
            | "key"
            | "using"
            | "write_intent"
            | "event"
            | "inout"
            | "out"
            | "readonly"
            | "at"
            | "cue"
            | "extends"
            | "handoff"
            | "keymap"
            | "mask"
            | "package"
            | "play"
            | "secret"
            | "to"
            | "transition"
    )
}

fn pseudo_state(s: &str) -> bool {
    matches!(
        s,
        "hover"
            | "pressed"
            | "focused"
            | "focus_visible"
            | "disabled"
            | "readonly"
            | "rtl"
            | "selected"
            | "checked"
            | "indeterminate"
            | "open"
            | "active"
            | "dragging"
            | "drop_target"
            | "invalid"
            | "high_contrast"
            | "reduced_motion"
            | "first_item"
            | "last_item"
    )
}

// A format literal is one token. A bit per delimiter distinguishes interpolation
// from nested groups. A zero frame over an expression resumes format text.
const FORMAT: u64 = 1 << 62;
const STACK_MASK: u64 = (1 << 44) - 1;
const COOKED: u64 = 1;
const COMMENT: u64 = 2;
const FENCE: u64 = 3;

async fn format_string(b: Bytes<'_>, i: &mut usize, state: &mut u64) -> Kind {
    let (mut stack, mut mode, mut depth) = if *state == 0 {
        *i += 2;
        (1, 0, 0)
    } else {
        (
            *state & STACK_MASK,
            (*state >> 44) & 3,
            (*state >> 46) & 0xffff,
        )
    };
    while *i < b.len() {
        b.visit(*i).await;
        let tail = b.tail(*i);
        let c = tail[0];
        *i += 1;
        match mode {
            COOKED => match c {
                b'\\' => *i += usize::from(*i < b.len()),
                b'"' => mode = 0,
                _ => {}
            },
            FENCE => {
                if c == b'"' && tail.tail(1).hashes(depth as usize).await {
                    *i += depth as usize;
                    mode = 0;
                    depth = 0;
                }
            }
            COMMENT => {
                if tail.starts_with(b"/*") {
                    depth += 1;
                    *i += 1;
                } else if tail.starts_with(b"*/") {
                    depth -= 1;
                    *i += 1;
                    if depth == 0 {
                        mode = 0;
                    }
                }
            }
            _ if stack == 1 || stack & 1 == 0 => match c {
                b'\\' => *i += usize::from(*i < b.len()),
                b'{' | b'}' if tail.get(1) == Some(&c) => *i += 1,
                b'{' => stack = (stack << 1) | 1,
                b'"' => {
                    stack >>= 1;
                    if stack == 0 {
                        break;
                    }
                }
                _ => {}
            },
            _ if tail.starts_with(b"//") => *i = b.len(),
            _ if tail.starts_with(b"/*") => {
                mode = COMMENT;
                depth = 1;
                *i += 1;
            }
            _ if tail.starts_with(b"f\"") => {
                stack <<= 1;
                *i += 1;
            }
            _ if c == b'r' && raw_fence(tail).await.is_some() => {
                mode = FENCE;
                depth = raw_fence(tail).await.unwrap_or_default() as u64;
                *i += depth as usize + 1;
            }
            _ => match c {
                b'"' => mode = COOKED,
                b'(' | b'[' | b'{' => stack = (stack << 1) | 1,
                b')' | b']' | b'}' => stack >>= 1,
                _ if name(c) => {
                    while b.get(*i).is_some_and(|&c| name(c)) {
                        b.visit(*i).await;
                        *i += 1;
                    }
                }
                _ => {}
            },
        }
        if stack > STACK_MASK || depth > 0xffff {
            *state = 0;
            *i = b.len();
            return Kind::DiagnosticError;
        }
    }
    *state = if stack == 0 {
        0
    } else {
        FORMAT | stack | (mode << 44) | (depth << 46)
    };
    Kind::String
}

async fn raw_fence(tail: Bytes<'_>) -> Option<usize> {
    if tail.get(0) != Some(&b'r') {
        return None;
    }
    let mut i = 1;
    while tail.get(i) == Some(&b'#') {
        tail.visit(i).await;
        i += 1;
    }
    (tail.get(i) == Some(&b'"')).then_some(i - 1)
}

async fn number(b: Bytes<'_>, i: &mut usize) -> Kind {
    let mut decimal = false;
    loop {
        *i += 1;
        while b.get(*i).is_some_and(u8::is_ascii_digit)
            || b.get(*i) == Some(&b'_') && b.get(*i + 1).is_some_and(u8::is_ascii_digit)
        {
            b.visit(*i).await;
            *i += 1;
        }
        if decimal || b.get(*i) != Some(&b'.') || !b.get(*i + 1).is_some_and(u8::is_ascii_digit) {
            break;
        }
        decimal = true;
        *i += 1;
    }
    if b.get(*i) == Some(&b'%') {
        *i += 1;
        return Kind::Number;
    }
    let suffix = *i;
    while b.get(*i).is_some_and(|&c| name(c)) {
        b.visit(*i).await;
        *i += 1;
    }
    match &*b.word(suffix..*i) {
        "" | "px" | "dp" | "rem" | "vw" | "vh" | "vmin" | "vmax" | "fr" | "x" | "ms" | "s"
        | "deg" | "rad" | "turn" => Kind::Number,
        "u64" if !decimal => Kind::Number,
        _ => Kind::DiagnosticError,
    }
}

async fn token_path(b: Bytes<'_>, i: &mut usize) -> Kind {
    *i += 1;
    if !b
        .get(*i)
        .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
    {
        return Kind::DiagnosticError;
    }
    while b.get(*i).is_some_and(|&c| name(c)) {
        b.visit(*i).await;
        *i += 1;
    }
    while b.tail(*i).starts_with(b"::")
        && b.get(*i + 2)
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
    {
        *i += 2;
        while b.get(*i).is_some_and(|&c| name(c)) {
            b.visit(*i).await;
            *i += 1;
        }
    }
    loop {
        if b.get(*i) == Some(&b'.')
            && b.get(*i + 1)
                .is_some_and(|c| c.is_ascii_lowercase() || *c == b'_')
        {
            *i += 1;
            while b.get(*i).is_some_and(|&c| name(c)) {
                b.visit(*i).await;
                *i += 1;
            }
        } else if b.tail(*i).starts_with(b"[\"") {
            let mut end = *i + 2;
            while end < b.len() && b[end] != b'"' {
                b.visit(end).await;
                end += 1 + usize::from(b[end] == b'\\');
            }
            if end >= b.len() || !b.tail(end).starts_with(b"\"]") {
                break;
            }
            *i = end + 2;
        } else {
            break;
        }
    }
    Kind::TokenRef
}

/// Returns whether `<` at `open_byte` in `line` starts a generic type list or a
/// `...root<Capability>` slice rather than a less-than comparison operator.
pub(crate) fn is_generic_angle_open(line: &str, open_byte: usize) -> bool {
    if line.as_bytes().get(open_byte) != Some(&b'<')
        || line.as_bytes().get(open_byte + 1) == Some(&b'=')
    {
        return false;
    }
    let mut before: Vec<(&str, Kind)> = Vec::new();
    let mut next_after: Option<(&str, Kind)> = None;
    tokenize_fret(line, 0, &mut |r, k| {
        if k == Kind::Comment {
            return;
        }
        if r.end <= open_byte {
            before.push((&line[r], k));
        } else if r.start > open_byte && next_after.is_none() {
            next_after = Some((&line[r], k));
        }
    });
    let Some(&(prev_text, prev_kind)) = before.last() else {
        return false;
    };
    if prev_kind == Kind::Type {
        return true;
    }
    // `...root /* trivia */ <Layout - pad>` inside node actuals `(` or `,`
    // (never list spread `[...root<lo || root>hi ? xs : ys]`).
    if prev_text == "root"
        && before.len() >= 2
        && before[before.len() - 2].0 == "..."
        && before
            .get(before.len().wrapping_sub(3))
            .is_none_or(|&(tok, _)| tok != "[")
        && next_after.is_some_and(|(_, k)| k == Kind::Type)
    {
        return true;
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScopeStage {
    None,
    ScopeHead,
    ScopeSep,
    StateReceiver,
    StateDot,
}

fn tokenize_fret(line: &str, state: u64, emit: &mut dyn FnMut(Range<usize>, Kind)) -> u64 {
    complete(lex_fret(Bytes::flat(line), state, emit))
}
async fn lex_fret(b: Bytes<'_>, mut state: u64, mut emit: impl FnMut(Range<usize>, Kind)) -> u64 {
    let mut i = 0;
    let mut prev_ends_value = false;
    let mut scope_stage = ScopeStage::None;
    while i < b.len() {
        b.visit(i).await;
        let start = i;
        let c = b[i];
        let rest = b.tail(i);
        let fence = raw_fence(rest).await;
        let mut next_ends_value = false;
        let mut next_scope = ScopeStage::None;
        let kind = if (FORMAT..RAW).contains(&state) || state == 0 && rest.starts_with(b"f\"") {
            next_ends_value = true;
            format_string(b, &mut i, &mut state).await
        } else if state >= RAW || state == 0 && fence.is_some() {
            let fence = fence.unwrap_or_default();
            if state == 0 {
                state = RAW + fence as u64;
                i += fence + 2;
            }
            let n = (state - RAW) as usize;
            while i < b.len() {
                b.visit(i).await;
                i += 1;
                if b[i - 1] == b'"' && n <= b.len() - i && b.tail(i).hashes(n).await {
                    i += n;
                    state = 0;
                    break;
                }
            }
            next_ends_value = true;
            Kind::String
        } else if state > 0 || rest.starts_with(b"/*") {
            while i < b.len() {
                b.visit(i).await;
                if b.tail(i).starts_with(b"/*") {
                    state += 1;
                    i += 2;
                } else if b.tail(i).starts_with(b"*/") {
                    state -= 1;
                    i += 2;
                    if state == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            emit(start..i, Kind::Comment);
            continue;
        } else if rest.starts_with(b"//") {
            i = b.len();
            emit(start..i, Kind::Comment);
            continue;
        } else if c == b'"' || c == b'\'' {
            let quote = b[i];
            i += 1;
            while i < b.len() {
                b.visit(i).await;
                let ch = b[i];
                i += 1;
                if ch == quote {
                    break;
                }
                if ch == b'\\' && i < b.len() {
                    i += 1;
                }
            }
            next_ends_value = true;
            Kind::String
        } else if c.is_ascii_whitespace() {
            i += 1;
            continue;
        } else if c == b'#' {
            i += 1;
            while i < b.len() && name(b[i]) {
                b.visit(i).await;
                i += 1;
            }
            let hex = b.word(start + 1..i);
            next_ends_value = true;
            if matches!(hex.len(), 3 | 4 | 6 | 8)
                && hex.as_bytes().iter().all(u8::is_ascii_hexdigit)
            {
                Kind::Number
            } else {
                Kind::DiagnosticError
            }
        } else if c.is_ascii_digit() {
            next_ends_value = true;
            number(b, &mut i).await
        } else if c == b'$' {
            next_ends_value = true;
            token_path(b, &mut i).await
        } else if rest.starts_with(b"&&") || rest.starts_with(b"||") || rest.starts_with(b"??") {
            i += 2;
            Kind::Operator
        } else if rest.starts_with(b"?.") {
            i += 2;
            next_ends_value = true;
            Kind::Operator
        } else if c == b'&'
            && b.get(i + 1)
                .is_some_and(|ch| ch.is_ascii_alphabetic() || *ch == b'_')
        {
            i += 2;
            while i < b.len() && name(b[i]) {
                b.visit(i).await;
                i += 1;
            }
            next_ends_value = true;
            next_scope = ScopeStage::StateReceiver;
            Kind::TokenRef
        } else if c == b'.' {
            if rest.starts_with(b"...") {
                i += 3;
                Kind::Operator
            } else if rest.starts_with(b"..") {
                i += 2;
                Kind::Operator
            } else if !prev_ends_value
                && b.get(i + 1)
                    .is_some_and(|ch| ch.is_ascii_alphabetic() || *ch == b'_')
            {
                let upper = b[i + 1].is_ascii_uppercase();
                i += 2;
                while i < b.len() && name(b[i]) {
                    b.visit(i).await;
                    i += 1;
                }
                next_ends_value = true;
                if upper { Kind::Type } else { Kind::TokenRef }
            } else {
                i += 1;
                next_scope = match scope_stage {
                    ScopeStage::StateReceiver => ScopeStage::StateDot,
                    _ => ScopeStage::None,
                };
                Kind::Punctuation
            }
        } else if rest.starts_with(b"::") {
            i += 2;
            if scope_stage == ScopeStage::ScopeHead {
                next_scope = ScopeStage::ScopeSep;
            }
            Kind::Punctuation
        } else if c == b'@' || name(c) {
            i += 1;
            while i < b.len() && name(b[i]) {
                b.visit(i).await;
                i += 1;
            }
            if c == b'@' {
                Kind::Directive
            } else {
                let word = &*b.word(start..i);
                if word == "inout"
                    && ((b.get(i) == Some(&b'?') && !matches!(b.get(i + 1), Some(b'?' | b'.')))
                        || (b.get(i) == Some(&b'!') && b.get(i + 1) != Some(&b'=')))
                {
                    i += 1;
                    Kind::Keyword
                } else if scope_stage == ScopeStage::StateDot && pseudo_state(word) {
                    next_ends_value = true;
                    Kind::Keyword
                } else if scope_stage == ScopeStage::ScopeSep {
                    next_ends_value = true;
                    next_scope = ScopeStage::StateReceiver;
                    if c.is_ascii_uppercase() {
                        Kind::Type
                    } else {
                        Kind::Identifier
                    }
                } else if word == "scope" && b.tail(i).starts_with(b"::") {
                    next_ends_value = true;
                    next_scope = ScopeStage::ScopeHead;
                    Kind::Keyword
                } else if c.is_ascii_uppercase() {
                    next_ends_value = true;
                    Kind::Type
                } else if keyword(word) {
                    next_ends_value = matches!(word, "true" | "false" | "null");
                    Kind::Keyword
                } else {
                    next_ends_value = true;
                    Kind::Identifier
                }
            }
        } else {
            i += 1;
            while !b.is_char_boundary(i) {
                b.visit(i).await;
                i += 1;
            }
            next_ends_value = matches!(c, b')' | b']' | b'}');
            if b"{}[](),.:;".contains(&c) {
                Kind::Punctuation
            } else {
                Kind::Operator
            }
        };
        prev_ends_value = next_ends_value;
        scope_stage = next_scope;
        emit(start..i, kind);
    }
    state
}

/// Cooperative work limits. A zero limit yields immediately. A regex dispatch
/// includes its bounded class lookup. The global safety cap also charges each
/// comparison. Syntax charges byte visits including their token and stack
/// updates, revisited lookahead, empty lines and individual output folds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct StepBudget {
    /// Maximum logical lines.
    pub max_lines: usize,
    /// Maximum input bytes per slice.
    pub max_bytes: usize,
    /// Maximum VM dispatches, literal bytes or scanner steps.
    pub max_steps: usize,
}
impl Default for StepBudget {
    fn default() -> Self {
        Self::UNLIMITED
    }
}
impl StepBudget {
    /// No cooperative pauses. Independent search safety limits still apply.
    pub const UNLIMITED: Self = Self::new(usize::MAX, usize::MAX, usize::MAX);
    /// Sets the three independent limits.
    pub const fn new(max_lines: usize, max_bytes: usize, max_steps: usize) -> Self {
        Self {
            max_lines,
            max_bytes,
            max_steps,
        }
    }
    pub(crate) fn paused(self) -> bool {
        self.max_lines == 0 || self.max_bytes == 0 || self.max_steps == 0
    }
}
/// Cooperative progress or terminal result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepResult<T> {
    /// Retained continuation, ready for another call.
    Yielded {
        /// Completed logical lines.
        processed_lines: usize,
        /// Total logical lines.
        total_lines: usize,
        /// Input high-water mark in bytes.
        scanned_bytes: usize,
    },
    /// Final output.
    Done(T),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LexicalCheckpoint {
    independent: bool,
    incoming: u64,
    outgoing: u64,
    header: usize,
}

const CHECKPOINT_CHUNK: usize = 128;

/// Chunked, structurally shared per-line lexical checkpoints (`128` rows per chunk).
/// Same-length edits copy only the touched 4 KiB chunk even when a painted
/// `PreparedViewportSnapshot` retains a clone of the previous `SyntaxPassResult`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Checkpoints {
    len: usize,
    chunks: Vec<Arc<Vec<Option<LexicalCheckpoint>>>>,
}
impl Checkpoints {
    fn is_empty(&self) -> bool {
        self.len == 0
    }
    fn get(&self, line: usize) -> Option<LexicalCheckpoint> {
        self.chunks
            .get(line / CHECKPOINT_CHUNK)
            .and_then(|c| c.get(line % CHECKPOINT_CHUNK))
            .copied()
            .flatten()
    }
    fn push(&mut self, value: Option<LexicalCheckpoint>) {
        if self
            .chunks
            .last()
            .is_none_or(|c| c.len() == CHECKPOINT_CHUNK || Arc::strong_count(c) > 1)
        {
            self.chunks
                .push(Arc::new(Vec::with_capacity(CHECKPOINT_CHUNK)));
        }
        Arc::make_mut(self.chunks.last_mut().unwrap()).push(value);
        self.len += 1;
    }
    fn push_nones_budgeted(
        &mut self,
        mut count: usize,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> bool {
        while count > 0 {
            if !checkpoint() {
                return false;
            }
            if let Some(last) = self.chunks.last_mut()
                && last.len() < CHECKPOINT_CHUNK
                && Arc::strong_count(last) == 1
            {
                let take = count.min(CHECKPOINT_CHUNK - last.len()).min(64);
                let new_len = last.len() + take;
                Arc::make_mut(last).resize(new_len, None);
                self.len += take;
                count -= take;
            } else {
                let take = count.min(CHECKPOINT_CHUNK);
                let mut v = Vec::with_capacity(take);
                let mut rem = take;
                while rem > 0 {
                    if !checkpoint() {
                        return false;
                    }
                    let step = rem.min(64);
                    v.resize(v.len() + step, None);
                    rem -= step;
                }
                self.chunks.push(Arc::new(v));
                self.len += take;
                count -= take;
            }
        }
        true
    }
    fn extend_from_range(&mut self, src: &Self, range: Range<usize>) {
        self.extend_from_range_budgeted(src, range, &mut || true);
    }
    fn extend_from_range_budgeted(
        &mut self,
        src: &Self,
        range: Range<usize>,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> bool {
        let mut at = range.start;
        while at < range.end {
            if !checkpoint() {
                return false;
            }
            let chunk_idx = at / CHECKPOINT_CHUNK;
            let offset = at % CHECKPOINT_CHUNK;
            let src_chunk = &src.chunks[chunk_idx];
            let avail = (src_chunk.len() - offset).min(range.end - at);
            if offset == 0
                && avail == src_chunk.len()
                && self
                    .chunks
                    .last()
                    .is_none_or(|c| c.len() == CHECKPOINT_CHUNK)
            {
                self.chunks.push(Arc::clone(src_chunk));
                self.len += avail;
                at += avail;
                continue;
            }
            if self
                .chunks
                .last()
                .is_none_or(|c| c.len() == CHECKPOINT_CHUNK || Arc::strong_count(c) > 1)
            {
                self.chunks
                    .push(Arc::new(Vec::with_capacity(CHECKPOINT_CHUNK)));
            }
            let dst = Arc::make_mut(self.chunks.last_mut().unwrap());
            let take = avail.min(CHECKPOINT_CHUNK - dst.len()).min(64);
            dst.extend_from_slice(&src_chunk[offset..offset + take]);
            self.len += take;
            at += take;
        }
        true
    }
    fn remap_budgeted(
        &self,
        new_len: usize,
        runs: Option<&[(Range<usize>, Range<usize>)]>,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Option<Self> {
        if self.is_empty() {
            return Some(Self::default());
        }
        let mut same_lines = false;
        if let Some(runs) = runs
            && self.len == new_len
        {
            same_lines = true;
            for (i, (a, b)) in runs.iter().enumerate() {
                if i & 63 == 63 && !checkpoint() {
                    return None;
                }
                if a != b {
                    same_lines = false;
                    break;
                }
            }
        }
        if same_lines && let Some(runs) = runs {
            let mut chunks = Vec::with_capacity(self.chunks.len());
            for (i, c) in self.chunks.iter().enumerate() {
                if i & 63 == 0 && !checkpoint() {
                    return None;
                }
                chunks.push(Arc::clone(c));
            }
            let mut next = Self {
                len: self.len,
                chunks,
            };
            for (a, _) in runs {
                let mut at = a.start;
                while at < a.end {
                    if !checkpoint() {
                        return None;
                    }
                    let chunk_idx = at / CHECKPOINT_CHUNK;
                    let offset = at % CHECKPOINT_CHUNK;
                    let chunk = Arc::make_mut(&mut next.chunks[chunk_idx]);
                    let end = (offset + (a.end - at).min(64)).min(chunk.len());
                    chunk[offset..end].fill(None);
                    at += end - offset;
                }
            }
            return Some(next);
        }
        let mut next = Self {
            len: 0,
            chunks: Vec::with_capacity(new_len.div_ceil(CHECKPOINT_CHUNK)),
        };
        if let Some(runs) = runs {
            let mut old = 0;
            for (a, b) in runs {
                if !next.extend_from_range_budgeted(self, old..a.start, &mut *checkpoint)
                    || !next.push_nones_budgeted(b.end - b.start, &mut *checkpoint)
                {
                    return None;
                }
                old = a.end;
            }
            if !next.extend_from_range_budgeted(self, old..self.len, &mut *checkpoint) {
                return None;
            }
            debug_assert_eq!(next.len, new_len);
        } else if !next.push_nones_budgeted(new_len, &mut *checkpoint) {
            return None;
        }
        Some(next)
    }
    fn remap(&mut self, new_len: usize, runs: Option<&[(Range<usize>, Range<usize>)]>) {
        if let Some(next) = self.remap_budgeted(new_len, runs, &mut || true) {
            *self = next;
        }
    }
}

/// Orders document captures as they arrive. Each insertion validates one range.
/// Exact ties retain the first capture (query priority).
#[derive(Debug)]
pub struct DocumentSyntaxBuilder {
    snapshot: Rope,
    language: &'static str,
    input: std::collections::BTreeMap<(usize, std::cmp::Reverse<usize>), (usize, HighlightSpan)>,
    folds: FoldOutput,
    scopes: Option<std::collections::BTreeMap<(usize, std::cmp::Reverse<usize>), ScopeHeaderKind>>,
}
impl DocumentSyntaxBuilder {
    /// Start a publication bound to a single snapshot.
    pub fn new(snapshot: Rope, language: &'static str) -> Self {
        Self {
            snapshot,
            language,
            input: Default::default(),
            folds: Default::default(),
            scopes: None,
        }
    }
    /// Insert a document capture, snapping outwards to whole scalars.
    pub fn highlight(&mut self, span: HighlightSpan) {
        self.highlight_with_priority(span, 0);
    }
    /// Lower pattern indices win exact ties, independently of match completion order.
    pub fn highlight_with_priority(&mut self, mut span: HighlightSpan, priority: usize) {
        if span.is_empty() {
            return;
        }
        span.start = self.snapshot.snap_boundary_floor(span.start);
        span.end = self.snapshot.snap_boundary_ceil(span.end);
        if !span.is_empty() {
            self.input
                .entry((span.start, std::cmp::Reverse(span.end)))
                .and_modify(|entry| {
                    if priority < entry.0 {
                        *entry = (priority, span);
                    }
                })
                .or_insert((priority, span));
        }
    }
    /// Disable fold inference even when the provider finds no declarations.
    pub fn use_explicit_scopes(&mut self) {
        self.scopes.get_or_insert_default();
    }
    /// Supply an explicit declaration. Otherwise structural folds provide headers.
    pub fn scope_header(&mut self, header: ScopeHeader) {
        if header.header_line < header.end_line && header.end_line < self.snapshot.line_count() {
            self.scopes
                .get_or_insert_default()
                .entry((header.header_line, std::cmp::Reverse(header.end_line)))
                .and_modify(|k| *k = (*k).min(header.kind))
                .or_insert(header.kind);
        }
    }
    /// Supply the declaration category already classified by a token or node scan.
    pub fn scoped_fold(&mut self, fold: StructuralFold, kind: ScopeHeaderKind) {
        if fold.range.end_line < self.snapshot.line_count() {
            self.folds.push_scoped(fold, kind);
        }
    }
    /// Keep the widest valid interval for this header.
    pub fn fold(&mut self, fold: StructuralFold) {
        if fold.range.end_line < self.snapshot.line_count() {
            self.folds.push(fold);
        }
    }
    /// Sweep sorted boundaries. The caller may suspend at each checkpoint or
    /// cancel by returning false. No batch sort or final copy is required.
    pub fn finish(mut self, mut checkpoint: impl FnMut() -> bool) -> Option<SyntaxPassResult> {
        let mut active: Vec<HighlightSpan> = Vec::new();
        let mut spans = Tokens::default();
        let mut at = 0;
        while !self.input.is_empty() || !active.is_empty() {
            if !checkpoint() {
                return None;
            }
            let next = self
                .input
                .first_key_value()
                .map(|(_, (_, span))| span.start);
            if active.last().is_some_and(|s| s.end <= at) {
                active.pop();
            } else if active.is_empty() || next == Some(at) {
                let (_, (_, span)) = self.input.pop_first().unwrap();
                at = span.start;
                active.push(span);
            } else {
                let top = *active.last().unwrap();
                let end = top.end.min(next.unwrap_or(usize::MAX));
                spans.push(HighlightSpan {
                    start: at,
                    end,
                    ..top
                });
                at = end;
            }
        }
        let mut scopes = folds::ScopeStack::default();
        let mut folds = Vec::with_capacity(self.folds.0.len());
        for (fold, kind) in self.folds.0.into_values() {
            if !checkpoint() {
                return None;
            }
            if self.scopes.is_none()
                && let Some(header) = ScopeHeader::from_fold(fold, kind)
            {
                scopes.push(header);
            }
            folds.push(fold);
        }
        if let Some(explicit) = self.scopes {
            for ((line, std::cmp::Reverse(end)), kind) in explicit {
                if !checkpoint() {
                    return None;
                }
                scopes.push(ScopeHeader::new(line, end, kind));
            }
        }
        Some(SyntaxPassResult {
            scope_headers: scopes.finish(self.snapshot.id()),
            snapshot: self.snapshot,
            language: self.language,
            spans: Arc::new(spans),
            folds: Arc::new(folds),
            checkpoints: Arc::default(),
        })
    }
}

/// Output in absolute document coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxPassResult {
    pub(crate) snapshot: Rope,
    language: &'static str,
    checkpoints: Arc<Checkpoints>,
    spans: Arc<Tokens>,
    folds: Arc<Vec<StructuralFold>>,
    scope_headers: ScopeHeaderIndex,
}
/// Outcome of a cooperatively budgeted incremental syntax splice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyntaxSpliceOutcome {
    /// Splice succeeded cleanly and produced a new pass sharing untouched token chunks.
    Spliced(SyntaxPassResult),
    /// A span, fold, or scope crossed the splice boundary; caller should fall back to a full pass.
    BoundaryCrossed,
    /// Cooperative checkpoint requested cancellation before completion.
    Cancelled,
}

impl SyntaxPassResult {
    /// Publishes absolute spans. Later starts win, then shorter ranges, then
    /// earlier input order. Outer styles resume on both sides of inner spans.
    pub fn from_document_spans(
        snapshot: Rope,
        language: &'static str,
        spans: impl IntoIterator<Item = HighlightSpan>,
        folds: Vec<StructuralFold>,
    ) -> Self {
        let mut builder = DocumentSyntaxBuilder::new(snapshot, language);
        for span in spans {
            builder.highlight(span);
        }
        for fold in folds {
            builder.fold(fold);
        }
        builder.finish(|| true).expect("uninterrupted publication")
    }

    /// Absolute token intervals. The first contiguous read after remapping
    /// materializes a slice. Use `iter_spans` for allocation-free iteration.
    pub fn spans(&self) -> &[HighlightSpan] {
        self.spans.flat()
    }
    /// Visits tokens without materializing a contiguous copy.
    pub fn iter_spans(&self) -> impl Iterator<Item = HighlightSpan> + '_ {
        self.spans.iter()
    }
    /// Whether any published span can affect paragraph geometry.
    pub fn affects_metrics(&self) -> bool {
        self.spans.affects_metrics
    }
    /// Constant-time identity check for caches of a completed or rebased publication.
    pub fn same_publication(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.spans, &other.spans)
    }
    /// Versioned declaration index for this publication.
    pub fn scope_headers(&self) -> &ScopeHeaderIndex {
        &self.scope_headers
    }
    /// Structural line ranges.
    pub fn folds(&self) -> &[StructuralFold] {
        &self.folds
    }
    /// Surviving tokens in a document interval, without flattening the pass.
    pub fn spans_in(&self, range: Range<usize>) -> impl Iterator<Item = HighlightSpan> + '_ {
        self.spans.in_range(range)
    }
    /// Rebase the publication and invalidate lexical checkpoints on touched rows.
    /// Supply the descriptor from this result's snapshot to `rope`.
    pub fn map(&mut self, rope: &Rope, desc: &ChangeDesc) {
        self.map_with_endings(rope, desc, false);
    }
    /// Rebase with known line-ending conversions preserving every logical line.
    pub fn map_with_endings(&mut self, rope: &Rope, desc: &ChangeDesc, endings: bool) {
        if endings && self.snapshot.line_count() == rope.line_count() {
            self.scope_headers = self.scope_headers.with_endings(rope);
            if let Some(spans) = Arc::get_mut(&mut self.spans) {
                spans.map_in_place(desc);
            } else {
                self.spans = Arc::new(self.spans.map(desc));
            }
            self.snapshot = rope.clone();
            return;
        }
        let runs = desc.line_runs_inline(&self.snapshot, rope, false);
        if !self.checkpoints.is_empty() {
            Arc::make_mut(&mut self.checkpoints).remap(rope.line_count(), runs.as_deref());
        }
        self.scope_headers =
            self.scope_headers
                .map_with_runs(&self.snapshot, rope, desc, runs.as_deref());
        if let Some(spans) = Arc::get_mut(&mut self.spans) {
            spans.map_in_place(desc);
        } else {
            self.spans = Arc::new(self.spans.map(desc));
        }
        if !self.folds.is_empty()
            && !runs.as_deref().is_some_and(|rs| {
                crate::fold::folds_unchanged_for_runs(
                    &self.folds,
                    &self.snapshot,
                    rope,
                    desc,
                    rs,
                    |f| f.range,
                )
            })
        {
            crate::fold::remap_folds_with_runs(
                Arc::make_mut(&mut self.folds),
                &self.snapshot,
                rope,
                desc,
                runs.as_deref(),
                |f| &mut f.range,
            );
        }
        self.snapshot = rope.clone();
    }
    /// Cooperatively rebase `self` across `desc`, yielding via `checkpoint`.
    /// Returns `false` if cancelled (leaving `self` untouched).
    pub fn map_budgeted(
        &mut self,
        rope: &Rope,
        desc: &ChangeDesc,
        mut checkpoint: impl FnMut() -> bool,
    ) -> bool {
        if !checkpoint() {
            return false;
        }
        let Ok(runs) = desc.line_runs_inline_budgeted(&self.snapshot, rope, false, &mut checkpoint)
        else {
            return false;
        };
        if !checkpoint() {
            return false;
        }
        let Some(scope_headers) = self.scope_headers.map_with_runs_budgeted(
            &self.snapshot,
            rope,
            desc,
            runs.as_deref(),
            &mut checkpoint,
        ) else {
            return false;
        };
        let Some(spans) = self.spans.map_budgeted(desc, &mut checkpoint) else {
            return false;
        };
        let unchanged_folds = if self.folds.is_empty() {
            true
        } else if let Some(rs) = runs.as_deref() {
            let Ok(unchanged) = crate::fold::folds_unchanged_for_runs_budgeted(
                &self.folds,
                &self.snapshot,
                rope,
                desc,
                rs,
                |f| f.range,
                &mut checkpoint,
            ) else {
                return false;
            };
            unchanged
        } else {
            false
        };
        let folds = if unchanged_folds {
            self.folds.clone()
        } else {
            let Some(next) = crate::fold::remap_folds_to_vec_budgeted(
                &self.folds,
                &self.snapshot,
                rope,
                desc,
                runs.as_deref(),
                |f| &mut f.range,
                &mut checkpoint,
            ) else {
                return false;
            };
            Arc::new(next)
        };
        let checkpoints = if self.checkpoints.is_empty() {
            self.checkpoints.clone()
        } else {
            let Some(next) = self.checkpoints.remap_budgeted(
                rope.line_count(),
                runs.as_deref(),
                &mut checkpoint,
            ) else {
                return false;
            };
            Arc::new(next)
        };
        self.scope_headers = scope_headers;
        self.spans = Arc::new(spans);
        self.folds = folds;
        self.checkpoints = checkpoints;
        self.snapshot = rope.clone();
        true
    }
    /// Splices a local publication covering disjoint `(byte_range, line_range)` into
    /// a remapped publication on the same snapshot, sharing untouched token chunks.
    /// Returns `None` if any span, fold, or scope crosses the splice boundaries.
    pub fn splice_range(
        &self,
        byte_range: Range<usize>,
        line_range: Range<usize>,
        patch: Self,
    ) -> Option<Self> {
        match self.splice_range_budgeted(byte_range, line_range, patch, || true) {
            SyntaxSpliceOutcome::Spliced(pass) => Some(pass),
            SyntaxSpliceOutcome::BoundaryCrossed | SyntaxSpliceOutcome::Cancelled => None,
        }
    }
    /// Cooperatively splices a local publication covering disjoint `(byte_range, line_range)`.
    pub fn splice_range_budgeted(
        &self,
        byte_range: Range<usize>,
        line_range: Range<usize>,
        patch: Self,
        mut checkpoint: impl FnMut() -> bool,
    ) -> SyntaxSpliceOutcome {
        if !checkpoint() {
            return SyntaxSpliceOutcome::Cancelled;
        }
        if self.snapshot.id() != patch.snapshot.id()
            || self.language != patch.language
            || !self.checkpoints.is_empty()
            || !patch.checkpoints.is_empty()
            || line_range.start > line_range.end
        {
            return SyntaxSpliceOutcome::BoundaryCrossed;
        }
        let spans = match self
            .spans
            .splice_budgeted(byte_range, &patch.spans, &mut checkpoint)
        {
            Ok(Some(spans)) => spans,
            Ok(None) => return SyntaxSpliceOutcome::BoundaryCrossed,
            Err(()) => return SyntaxSpliceOutcome::Cancelled,
        };
        if !checkpoint() {
            return SyntaxSpliceOutcome::Cancelled;
        }
        let scope_headers = match self.scope_headers.splice_budgeted(
            line_range.clone(),
            &patch.scope_headers,
            &mut checkpoint,
        ) {
            Ok(Some(headers)) => headers,
            Ok(None) => return SyntaxSpliceOutcome::BoundaryCrossed,
            Err(()) => return SyntaxSpliceOutcome::Cancelled,
        };
        if !checkpoint() {
            return SyntaxSpliceOutcome::Cancelled;
        }
        for (i, f) in patch.folds.iter().enumerate() {
            if i & 63 == 63 && !checkpoint() {
                return SyntaxSpliceOutcome::Cancelled;
            }
            if f.range.start_line < line_range.start || f.range.end_line >= line_range.end {
                return SyntaxSpliceOutcome::BoundaryCrossed;
            }
        }
        let prefix_len = self
            .folds
            .partition_point(|f| f.range.start_line < line_range.start);
        for (i, f) in self.folds[..prefix_len].iter().enumerate() {
            if i & 63 == 63 && !checkpoint() {
                return SyntaxSpliceOutcome::Cancelled;
            }
            if f.range.end_line >= line_range.start {
                return SyntaxSpliceOutcome::BoundaryCrossed;
            }
        }
        let suffix_start = self
            .folds
            .partition_point(|f| f.range.start_line < line_range.end);
        for (i, f) in self.folds[prefix_len..suffix_start].iter().enumerate() {
            if i & 63 == 63 && !checkpoint() {
                return SyntaxSpliceOutcome::Cancelled;
            }
            if f.range.end_line >= line_range.end {
                return SyntaxSpliceOutcome::BoundaryCrossed;
            }
        }
        let mut folds =
            Vec::with_capacity(prefix_len + patch.folds.len() + (self.folds.len() - suffix_start));
        for slice in [
            &self.folds[..prefix_len],
            &patch.folds[..],
            &self.folds[suffix_start..],
        ] {
            for chunk in slice.chunks(64) {
                if !checkpoint() {
                    return SyntaxSpliceOutcome::Cancelled;
                }
                folds.extend_from_slice(chunk);
            }
        }
        SyntaxSpliceOutcome::Spliced(Self {
            snapshot: patch.snapshot,
            language: self.language,
            checkpoints: Arc::default(),
            spans: Arc::new(spans),
            folds: Arc::new(folds),
            scope_headers,
        })
    }
}
async fn scan_pass<G: SyntaxProvider + ?Sized>(
    rope: &Rope,
    provider: &G,
    lines: Range<usize>,
    mut state: u64,
    meter: &Meter,
    keep_tokens: bool,
    previous: Option<&SyntaxPassResult>,
) -> SyntaxPassResult {
    // Standalone steppers and fold queries have no persistent view to own a
    // session. Keep one for this pass and never send fragments to its grammar.
    if let Some(mut session) = provider.create_session() {
        let mut result = std::future::poll_fn(|_| match session.step(rope, meter.remaining()) {
            StepResult::Done(result) => Poll::Ready(result),
            StepResult::Yielded {
                processed_lines,
                scanned_bytes,
                ..
            } => {
                meter.processed.store(processed_lines, Relaxed);
                meter.offset.store(scanned_bytes, Relaxed);
                Poll::Pending
            }
        })
        .await;
        drop(session);
        if !keep_tokens {
            Arc::make_mut(&mut result.folds)
                .retain(|f| lines.contains(&f.range.start_line) && f.range.end_line < lines.end);
        }
        return result;
    }
    let mut checkpoints = Checkpoints::default();
    let mut scanner = provider.fold_scanner();
    let mut spans = Tokens::default();
    let mut remaining = lines.start..lines.end.min(rope.line_count());
    while let Some(line) = remaining.next() {
        let fresh = scanner.at_boundary();
        // Copy blocks of structurally independent rows directly, including
        // their token chunks. No rope contents or lexer callbacks are needed.
        if fresh && let Some(pass) = previous {
            let mut end = line;
            let mut next = state;
            while end < remaining.end
                && end - line < 128
                && let Some(c) = pass.checkpoints.get(end)
                && c.independent
                && c.incoming == next
            {
                next = c.outgoing;
                end += 1;
            }
            if end > line {
                meter.work().await;
                let start_byte = rope.line_start_byte(line).unwrap();
                let end_byte = rope.line_start_byte(end).unwrap_or(rope.len_bytes());
                spans.reuse(&pass.spans, start_byte..end_byte, meter).await;
                checkpoints.extend_from_range(&pass.checkpoints, line..end);
                state = next;
                remaining.start = end;
                meter.offset.store(end_byte, Relaxed);
                meter.processed.store(end, Relaxed);
                continue;
            }
        }
        let range = rope.line_content_range(line).unwrap();
        let bytes = Bytes::tree(rope, range.clone(), meter);
        let incoming = state;
        // Unchanged rows are reusable only after the incoming state converges.
        // Fold scanners can be stateful across disjoint edits. Replay their events
        // under the step budget without sending cached rows through the lexer.
        let cached = previous.and_then(|pass| {
            pass.checkpoints
                .get(line)
                .filter(|c| c.incoming == state)
                .map(|c| (pass, c))
        });
        if cached.is_some() {
            meter.work().await;
        } else {
            meter.begin_line().await;
        }
        let mut header = cached.map_or(0, |(_, c)| c.header);
        while matches!(bytes.get(header), Some(b' ' | b'\t')) {
            bytes.visit(header).await;
            header += 1;
        }
        let mut limit = (header + 64).min(bytes.len());
        while !bytes.is_char_boundary(limit) {
            limit -= 1;
        }
        meter.through(range.start + limit).await;
        scanner.begin(
            line,
            state,
            &bytes.text(header..limit),
            provider.line_comment(),
            !provider.bracket_pairs().is_empty(),
        );
        if let Some((pass, checkpoint)) = cached {
            for span in pass.spans.in_range(range.clone()) {
                meter.work().await;
                let local = HighlightSpan {
                    start: span.start - range.start,
                    end: span.end - range.start,
                    ..span
                };
                scanner.token(line, local, bytes.char_at(local.start).unwrap());
                spans.push(span);
            }
            state = checkpoint.outgoing;
            scanner.end(line, state);
            checkpoints.push(Some(LexicalCheckpoint {
                independent: fresh && scanner.at_boundary(),
                ..checkpoint
            }));
            meter
                .offset
                .store(rope.line_range(line).unwrap().end, Relaxed);
            meter.processed.store(line + 1, Relaxed);
            continue;
        }
        let mut last = 0;
        let mut emit = |mut span: HighlightSpan| {
            if span.start < last
                || span.is_empty()
                || span.end > bytes.len()
                || !bytes.is_char_boundary(span.start)
                || !bytes.is_char_boundary(span.end)
            {
                return;
            }
            last = span.end;
            scanner.token(line, span, bytes.char_at(span.start).unwrap());
            if keep_tokens {
                span.start += range.start;
                span.end += range.start;
                spans.push(span);
            }
        };
        use BuiltInLanguage::*;
        state = match provider.streaming_language() {
            Some(Rust) => lex_rust(bytes, state, &mut emit).await,
            Some(Json) => lex_json(bytes, state, &mut emit).await,
            Some(Wgsl) => lex_wgsl(bytes, state, &mut emit).await,
            Some(Fret) => {
                lex_fret(bytes, state, |r, k| {
                    emit(HighlightSpan::new(r.start, r.end, k))
                })
                .await
            }
            Some(PlainText) => 0,
            None => {
                let mut start = 0;
                loop {
                    let mut end = (start + 64).min(bytes.len());
                    while !bytes.is_char_boundary(end) {
                        end -= 1;
                    }
                    if start > 0 && range.start + end <= meter.offset.load(Relaxed) && end > start {
                        meter.work().await;
                    } else {
                        meter.through(range.start + end).await;
                    }
                    state = provider.tokenize_fragment(
                        &bytes.text(start..end),
                        start,
                        end == bytes.len(),
                        state,
                        &mut |mut span| {
                            if span.end <= end - start && span.start < span.end {
                                span.start += start;
                                span.end += start;
                                emit(span);
                            }
                        },
                    );
                    if end == bytes.len() {
                        break;
                    }
                    start = end;
                }
                state
            }
        };
        let end = rope.line_range(line).unwrap().end;
        meter.through(end).await;
        if end == range.start {
            meter.work().await;
        }
        scanner.end(line, state);
        if keep_tokens {
            checkpoints.push(Some(LexicalCheckpoint {
                independent: fresh && scanner.at_boundary(),
                incoming,
                outgoing: state,
                header,
            }));
        }
        meter.processed.store(line + 1, Relaxed);
    }
    let ordered = scanner.finish();
    let mut folds = Vec::with_capacity(ordered.0.len());
    let mut scopes = folds::ScopeStack::default();
    for (fold, kind) in ordered.0.into_values() {
        meter.work().await;
        if let Some(header) = ScopeHeader::from_fold(fold, kind) {
            scopes.push(header);
        }
        folds.push(fold);
    }
    SyntaxPassResult {
        scope_headers: scopes.finish(rope.id()),
        language: provider.id(),
        checkpoints: Arc::new(checkpoints),
        snapshot: rope.clone(),
        spans: Arc::new(spans),
        folds: Arc::new(folds),
    }
}
/// A persistent lexical continuation, polled only by the host. No executor is required.
pub struct SyntaxStepper<'a> {
    task: Pin<Box<dyn Future<Output = SyntaxPassResult> + Send + 'a>>,
    meter: Arc<Meter>,
    total_lines: usize,
    used: StepBudget,
}
impl fmt::Debug for SyntaxStepper<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyntaxStepper")
            .field("total_lines", &self.total_lines)
            .finish_non_exhaustive()
    }
}
impl<'a> SyntaxStepper<'a> {
    /// Binds to one immutable rope and language.
    pub fn new(rope: &Rope, provider: &'a dyn SyntaxProvider) -> Self {
        let meter = Arc::new(Meter::default());
        let work = meter.clone();
        let total_lines = rope.line_count();
        let snapshot = rope.clone();
        let task = Box::pin(async move {
            scan_pass(&snapshot, provider, 0..total_lines, 0, &work, true, None).await
        });
        Self {
            task,
            meter,
            total_lines,
            used: StepBudget::new(0, 0, 0),
        }
    }
    /// Refresh a remapped publication using an owned grammar. Only changed
    /// lines and lines whose incoming lexical state changed are re-lexed.
    pub fn refresh(
        rope: &Rope,
        provider: Arc<dyn SyntaxProvider>,
        previous: Option<SyntaxPassResult>,
    ) -> SyntaxStepper<'static> {
        let meter = Arc::new(Meter::default());
        let work = meter.clone();
        let total_lines = rope.line_count();
        let snapshot = rope.clone();
        let task = Box::pin(async move {
            let previous = previous.filter(|p| {
                !p.checkpoints.is_empty() && p.language == provider.id() && p.snapshot == snapshot
            });
            scan_pass(
                &snapshot,
                provider.as_ref(),
                0..total_lines,
                0,
                &work,
                true,
                previous.as_ref(),
            )
            .await
        });
        SyntaxStepper {
            task,
            meter,
            total_lines,
            used: StepBudget::new(0, 0, 0),
        }
    }
    /// Lines entered, bytes consumed and scanner work charged in the previous slice.
    /// Document sessions report progress via `StepResult` and have no line scanner charges.
    pub fn last_work(&self) -> StepBudget {
        self.used
    }
    /// Advances a pass. Consume the result once on completion.
    pub fn step(&mut self, budget: StepBudget) -> StepResult<SyntaxPassResult> {
        self.meter.reset(budget);
        let poll = if budget.paused() {
            Poll::Pending
        } else {
            self.task
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
        };
        self.used = self.meter.used(budget);
        match poll {
            Poll::Pending => StepResult::Yielded {
                processed_lines: self.meter.processed.load(Relaxed),
                total_lines: self.total_lines,
                scanned_bytes: self.meter.offset.load(Relaxed),
            },
            Poll::Ready(output) => StepResult::Done(output),
        }
    }
}
/// Last published syntax pass and rescheduling state.
#[derive(Debug, Default)]
pub struct SyntaxDocumentState {
    pub(crate) result: Option<SyntaxPassResult>,
    // Remapping changes the snapshot, but never advances the lexer's actual input revision.
    pub(crate) source_revision: u64,
    pub(crate) needs_reschedule: bool,
}
impl SyntaxDocumentState {
    /// Most recent usable output.
    pub fn result(&self) -> Option<&SyntaxPassResult> {
        self.result.as_ref()
    }
    /// The host should schedule another pass against the current revision.
    pub fn needs_reschedule(&self) -> bool {
        self.needs_reschedule
    }
    pub(crate) fn remap(&mut self, new: &Rope, desc: &ChangeDesc) {
        if let Some(result) = &mut self.result {
            result.map(new, desc);
        }
        self.needs_reschedule = true;
    }
}
/// Publication decision for an asynchronous pass.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum AsyncApplyOutcome {
    /// Exact snapshot installed.
    Applied,
    /// Surviving spans mapped to current coordinates.
    Rebased,
    /// A more recent pass already supplies the published spans.
    Superseded,
    /// Stale output discarded and a new pass requested.
    EvictedNeedsReschedule {
        /// Revision to schedule.
        latest_rev: u64,
    },
    /// Future, invalid or otherwise unrelated result.
    InvalidRevision,
}

#[cfg(test)]
mod budgeted_remap_tests {
    use super::*;
    use crate::{ChangeSet, RustGrammar, TextEdit};

    #[test]
    fn map_budgeted_cancels_mid_checkpoint_remap_without_mutating_self() {
        let mut text = String::new();
        for i in 0..4096 {
            text.push_str(&format!("let v{i} = {i};\n"));
        }
        let old = Rope::from_text(&text);
        let mut stepper = SyntaxStepper::new(&old, &RustGrammar);
        let StepResult::Done(mut pass) = stepper.step(StepBudget::UNLIMITED) else {
            panic!("lexical pass must finish");
        };
        assert!(!pass.checkpoints.is_empty());
        let original = pass.clone();

        // Insert a newline at the top, shifting all 4,096 checkpoints off chunk boundaries.
        let cs = ChangeSet::from_edits(old.len_bytes(), [TextEdit::insert(0, "\n")]).unwrap();
        let mut new = old.clone();
        new.apply_change_set(&cs).unwrap();

        // Allow enough checkpoints to pass scope/spans/folds, then cancel inside Checkpoints::remap_budgeted.
        let mut budget = 0usize;
        let mut cancelled_at = None;
        loop {
            let mut left = budget;
            let mut probe = pass.clone();
            if probe.map_budgeted(&new, cs.desc(), || {
                if left == 0 {
                    return false;
                }
                left -= 1;
                true
            }) {
                break;
            }
            // Cancelled pass must leave every field untouched.
            assert_eq!(probe, original);
            cancelled_at = Some(budget);
            budget += 1;
            assert!(budget < 20_000);
        }
        // Checkpoints remap across 4096 lines must take at least 4096/64 = 64 checkpoint steps.
        assert!(
            cancelled_at.unwrap_or(0) >= 64,
            "expected cooperative cancellation across checkpoint chunks, stopped at {cancelled_at:?}"
        );
        // Full budgeted remap matches unlimited map exactly.
        let mut expected = original;
        expected.map(&new, cs.desc());
        assert!(pass.map_budgeted(&new, cs.desc(), || true));
        assert_eq!(pass, expected);
    }

    #[test]
    fn map_budgeted_meters_same_line_count_checkpoint_chunk_cloning() {
        let mut text = String::new();
        for i in 0..16_384 {
            text.push_str(&format!("let v{i} = {i};\n"));
        }
        let old = Rope::from_text(&text);
        let mut stepper = SyntaxStepper::new(&old, &RustGrammar);
        let StepResult::Done(pass) = stepper.step(StepBudget::UNLIMITED) else {
            panic!("lexical pass must finish");
        };
        assert!(pass.checkpoints.chunks.len() >= 128);
        // Same-line-count edit on line 0 hits the same_lines fast path in Checkpoints::remap_budgeted.
        let cs = ChangeSet::from_edits(old.len_bytes(), [TextEdit::replace(4, 6, "w0")]).unwrap();
        let mut new = old.clone();
        new.apply_change_set(&cs).unwrap();

        let mut same_line_checks = 0usize;
        let mut probe = pass.clone();
        assert!(probe.map_budgeted(&new, cs.desc(), || {
            same_line_checks += 1;
            true
        }));
        assert!(
            same_line_checks >= 4,
            "same-line checkpoint copy must invoke multiple checkpoints, got {same_line_checks}"
        );
        // Cancelling halfway through the same-line checkpoint copy leaves `probe` untouched.
        let limit = same_line_checks - 1;
        let mut seen = 0usize;
        let mut cancelled = pass.clone();
        assert!(!cancelled.map_budgeted(&new, cs.desc(), || {
            if seen >= limit {
                return false;
            }
            seen += 1;
            true
        }));
        assert_eq!(cancelled, pass);

        // Directly isolate `Checkpoints::remap_budgeted` with 192 chunks and empty `runs`
        // so chunk-reference cloning itself must fire multiple cooperative checkpoints
        // (192 / 64 = 3 checkpoints) and abort atomically if cancelled mid-copy.
        let mut direct_cp = Checkpoints::default();
        for i in 0..(192 * CHECKPOINT_CHUNK) {
            direct_cp.push(Some(LexicalCheckpoint {
                independent: true,
                incoming: 0,
                outgoing: 0,
                header: i,
            }));
        }
        assert_eq!(direct_cp.chunks.len(), 192);
        let mut copy_checks = 0usize;
        let rebuilt = direct_cp.remap_budgeted(direct_cp.len, Some(&[]), &mut || {
            copy_checks += 1;
            true
        });
        assert!(rebuilt.is_some());
        assert!(
            copy_checks >= 3,
            "192-chunk same-line copy must meter every 64 chunks, got {copy_checks}"
        );
        let mut cancel_seen = 0usize;
        let aborted = direct_cp.remap_budgeted(direct_cp.len, Some(&[]), &mut || {
            cancel_seen += 1;
            cancel_seen < 2
        });
        assert!(
            aborted.is_none(),
            "cancelling on 2nd chunk-copy checkpoint must abort"
        );
        assert_eq!(direct_cp.chunks.len(), 192);

        // Separately isolate same-line-count `runs` equivalence scanning with 192 runs.
        let many_runs: Vec<(Range<usize>, Range<usize>)> = (0..192)
            .map(|i| (i * 2..i * 2 + 1, i * 2..i * 2 + 1))
            .collect();
        let mut run_checks = 0usize;
        let mut tiny_cp = Checkpoints::default();
        for i in 0..400 {
            tiny_cp.push(Some(LexicalCheckpoint {
                independent: true,
                incoming: 0,
                outgoing: 0,
                header: i,
            }));
        }
        assert!(
            tiny_cp
                .remap_budgeted(tiny_cp.len, Some(&many_runs), &mut || {
                    run_checks += 1;
                    true
                })
                .is_some()
        );
        assert!(
            run_checks >= 3,
            "192 same-line runs must meter equivalence scanning every 64 runs, got {run_checks}"
        );
    }

    #[test]
    fn map_budgeted_meters_deep_shared_end_scopes_and_sparse_prefix_edits() {
        use crate::{ScopeHeader, ScopeHeaderKind};
        let mut text = String::new();
        for i in 0..600 {
            text.push_str(&format!("line_{i:04}();\n"));
        }
        let old = Rope::from_text(&text);
        let mut scopes = Vec::new();
        // 256 nested scopes all closing on line 300, followed by a disjoint scope on 400..500.
        for i in 0..256 {
            scopes.push(ScopeHeader::new(i, 300, ScopeHeaderKind::Block));
        }
        scopes.push(ScopeHeader::new(400, 500, ScopeHeaderKind::Function));
        let mut builder = DocumentSyntaxBuilder::new(old.clone(), "rust");
        builder.highlight(HighlightSpan::new(
            old.line_start_byte(550).unwrap(),
            old.line_start_byte(550).unwrap() + 4,
            crate::HighlightTokenKind::Keyword,
        ));
        builder.fold(StructuralFold::new(500, 580, crate::FoldKind::Block));
        for scope in scopes {
            builder.scope_header(scope);
        }
        let pass = builder.finish(|| true).unwrap();
        // 200 disjoint prefix edits before the sparse tail token & fold.
        let edits: Vec<_> = (0..200)
            .map(|i| {
                let at = old.line_start_byte(i * 2).unwrap();
                TextEdit::insert(at, "x")
            })
            .collect();
        let cs = ChangeSet::from_edits(old.len_bytes(), edits).unwrap();
        let mut new = old.clone();
        new.apply_change_set(&cs).unwrap();

        let mut checkpoints = 0usize;
        let mut mapped = pass.clone();
        assert!(mapped.map_budgeted(&new, cs.desc(), || {
            checkpoints += 1;
            true
        }));
        // 200 edits + 256 nested scope pops + 257 scopes must trigger multiple checkpoints.
        assert!(
            checkpoints >= 10,
            "expected inner pop/index checkpoints >= 10, got {checkpoints}"
        );
        let mut expected = pass;
        expected.map(&new, cs.desc());
        assert_eq!(mapped, expected);
    }
}
