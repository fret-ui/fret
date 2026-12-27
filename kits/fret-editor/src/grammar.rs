//! Pluggable incremental [`LanguageGrammar`] trait and built-in zero-dependency streaming grammars.
//!
//! Designed so `kits/fret-editor` stays zero-dependency and WASM-lean (with [`FretGrammar`] as
//! the default backend), while optional companion crates such as `kits/fret-editor-treesitter`
//! can plug in incremental AST highlighting, structural folding, and selection expansion through
//! the exact same [`LanguageGrammar`] seam (ADR-0030).

use std::{fmt, ops::Range};

use crate::{
    FoldRange, FretTokenizer, HighlightTokenKind, LineTokenizer, Rope,
    selection::{is_word_char, snap_grapheme_ceil_rope, snap_grapheme_floor_rope},
};

use HighlightTokenKind as Kind;

/// A single syntax-highlighted byte span within one logical line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct HighlightSpan {
    /// Inclusive line-relative UTF-8 byte start.
    pub start: usize,
    /// Exclusive line-relative UTF-8 byte end.
    pub end: usize,
    /// Semantic token class.
    pub kind: HighlightTokenKind,
}

impl HighlightSpan {
    /// Constructs a line-relative syntax highlight span.
    #[inline]
    #[must_use]
    pub const fn new(start: usize, end: usize, kind: HighlightTokenKind) -> Self {
        Self { start, end, kind }
    }

    /// Returns the half-open line-relative byte range `self.start..self.end`.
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

/// Built-in zero-dependency languages bundled directly with `fret-editor`.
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

    /// Instantiates a boxed [`LanguageGrammar`] for this built-in language.
    #[must_use]
    pub fn into_grammar(self) -> Box<dyn LanguageGrammar> {
        match self {
            Self::Fret => Box::new(FretGrammar),
            Self::Rust => Box::new(RustGrammar),
            Self::Json => Box::new(JsonGrammar),
            Self::Wgsl => Box::new(WgslGrammar),
            Self::PlainText => Box::new(PlainTextGrammar),
        }
    }
}

/// Resolves a built-in [`LanguageGrammar`] by language ID or extension, falling back to
/// [`PlainTextGrammar`] for unrecognized identifiers.
#[must_use]
pub fn grammar_for_language(id: &str) -> Box<dyn LanguageGrammar> {
    BuiltInLanguage::from_id(id)
        .unwrap_or(BuiltInLanguage::PlainText)
        .into_grammar()
}

/// Pluggable syntax, structural folding, bracket matching, and selection-expansion grammar seam.
///
/// State `0` always represents the initial lexer state at line `0`. Two equal outgoing `u64`
/// state fingerprints must imply identical future tokenization so incremental re-highlighting
/// can halt immediately upon state convergence.
pub trait LanguageGrammar: fmt::Debug + Send + Sync {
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

    /// Tokenizes one logical line (without trailing line break), emitting line-relative
    /// [`HighlightSpan`]s and returning the outgoing incremental state fingerprint.
    fn tokenize_line(&self, line: &str, state: u64, emit: &mut dyn FnMut(HighlightSpan)) -> u64;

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

/// Zero-overhead adapter exposing any `&dyn LanguageGrammar` as a [`LineTokenizer`] for
/// [`crate::HighlightState`].
#[derive(Debug, Clone, Copy)]
pub struct GrammarTokenizer<'a, G: LanguageGrammar + ?Sized>(&'a G);

impl<'a, G: LanguageGrammar + ?Sized> GrammarTokenizer<'a, G> {
    /// Wraps a borrowed [`LanguageGrammar`] for incremental [`crate::HighlightState`] updates.
    #[inline]
    #[must_use]
    pub const fn new(grammar: &'a G) -> Self {
        Self(grammar)
    }

    /// Borrows the underlying [`LanguageGrammar`].
    #[inline]
    #[must_use]
    pub const fn grammar(self) -> &'a G {
        self.0
    }
}

impl<G: LanguageGrammar + ?Sized> LineTokenizer for GrammarTokenizer<'_, G> {
    fn tokenize_line(
        &self,
        line: &str,
        state: u64,
        emit: &mut dyn FnMut(Range<usize>, HighlightTokenKind),
    ) -> u64 {
        self.0
            .tokenize_line(line, state, &mut |span| emit(span.range(), span.kind))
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
pub(crate) fn grammar_matching_bracket<G: LanguageGrammar + ?Sized>(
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
                    if c == '<' {
                        let ident = line[..abs_local]
                            .rsplit(|x: char| !x.is_ascii_alphanumeric() && x != '_')
                            .next()
                            .unwrap_or_default();
                        if !ident.starts_with(|x: char| x.is_ascii_uppercase())
                            && !line[..abs_local].ends_with("...root")
                        {
                            continue;
                        }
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

/// Streams logical lines without flattening `rope` to extract braced blocks, array blocks,
/// multi-line comments, and contiguous import/use runs without emitting crossing folds.
fn default_extract_structural_folds<G: LanguageGrammar + ?Sized>(
    grammar: &G,
    rope: &Rope,
    lines: Range<usize>,
    initial_state: u64,
) -> Vec<StructuralFold> {
    let total = rope.line_count();
    let start_line = lines.start.min(total);
    let end_line = lines.end.min(total);
    if start_line >= end_line {
        return Vec::new();
    }

    let mut folds = Vec::new();
    let mut brace_stack: Vec<(char, usize, FoldKind)> = Vec::new();
    let mut line_buf = String::with_capacity(256);
    let mut state = initial_state;

    let mut block_comment_start: Option<usize> = None;
    let mut line_comment_run: Option<(usize, usize)> = None;
    let mut import_run: Option<(usize, usize)> = None;

    let flush_line_comment = |run: &mut Option<(usize, usize)>, out: &mut Vec<StructuralFold>| {
        if let Some((s, e)) = run.take()
            && e.saturating_sub(s) >= 2
        {
            out.push(StructuralFold::new(s, e, FoldKind::Comment));
        }
    };
    let flush_import = |run: &mut Option<(usize, usize)>, out: &mut Vec<StructuralFold>| {
        if let Some((s, e)) = run.take()
            && e > s
        {
            out.push(StructuralFold::new(s, e, FoldKind::Imports));
        }
    };

    let line_comment_prefix = grammar.line_comment();

    for line_idx in start_line..end_line {
        let _ = rope.write_line_to(line_idx, false, &mut line_buf);
        let trimmed = line_buf.trim_start_matches([' ', '\t']);

        // Track contiguous single-line comment runs.
        if let Some(prefix) = line_comment_prefix
            && state == 0
            && trimmed.starts_with(prefix)
        {
            match &mut line_comment_run {
                Some((_, e)) => *e = line_idx,
                None => line_comment_run = Some((line_idx, line_idx)),
            }
        } else {
            flush_line_comment(&mut line_comment_run, &mut folds);
        }

        // Track contiguous import/use blocks when at top-level or brace depth 0.
        let is_import_line = state == 0
            && brace_stack.is_empty()
            && (trimmed.starts_with("import ")
                || trimmed.starts_with("use ")
                || trimmed.starts_with("pub use ")
                || trimmed.starts_with("from "));
        if is_import_line {
            match &mut import_run {
                Some((_, e)) => *e = line_idx,
                None => import_run = Some((line_idx, line_idx)),
            }
        } else if !trimmed.is_empty() {
            flush_import(&mut import_run, &mut folds);
        }

        let header_kind = classify_block_header(trimmed);
        let mut saw_comment = false;

        let next_state = grammar.tokenize_line(&line_buf, state, &mut |span| {
            if span.kind == Kind::Comment {
                saw_comment = true;
                return;
            }
            if !matches!(span.kind, Kind::Punctuation | Kind::Operator) {
                return;
            }
            let Some(tok) = line_buf.get(span.range()) else {
                return;
            };
            for ch in tok.chars() {
                match ch {
                    '{' => brace_stack.push(('}', line_idx, header_kind)),
                    '[' => brace_stack.push((']', line_idx, FoldKind::Array)),
                    '}' | ']' => {
                        // Discard unmatched inner openers above a matching opener so mismatched
                        // delimiters (`{\n[\n}\n]`) never emit crossing folds.
                        if let Some(pos) = brace_stack.iter().rposition(|&(exp, _, _)| exp == ch) {
                            let (_, open_line, kind) = brace_stack[pos];
                            brace_stack.truncate(pos);
                            if line_idx > open_line {
                                folds.push(StructuralFold::new(open_line, line_idx, kind));
                            }
                        }
                    }
                    _ => {}
                }
            }
        });

        // Multi-line block comment detection via state transition.
        if state == 0 && next_state != 0 && saw_comment {
            block_comment_start = Some(line_idx);
        } else if state != 0
            && next_state == 0
            && let Some(start) = block_comment_start.take()
            && line_idx > start
        {
            folds.push(StructuralFold::new(start, line_idx, FoldKind::Comment));
        }

        state = next_state;
    }

    flush_line_comment(&mut line_comment_run, &mut folds);
    flush_import(&mut import_run, &mut folds);

    // Sort in ascending document order (outermost/longest first at equal start_line) and deduplicate
    // equal start_line headers keeping the widest span.
    folds.sort_unstable_by(|a, b| {
        a.range
            .start_line
            .cmp(&b.range.start_line)
            .then_with(|| b.range.end_line.cmp(&a.range.end_line))
    });
    folds.dedup_by_key(|f| f.range.start_line);
    folds
}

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
pub(crate) fn default_expand_selection<G: LanguageGrammar + ?Sized>(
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
    let end_line = rope.byte_to_line(current.end.saturating_sub(usize::from(current.end > 0)));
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

/// Default zero-dependency `@fret(1)` language grammar wrapping [`FretTokenizer`].
#[derive(Debug, Default, Clone, Copy)]
pub struct FretGrammar;

impl LanguageGrammar for FretGrammar {
    fn id(&self) -> &'static str {
        "fret"
    }

    fn name(&self) -> &'static str {
        "Fret"
    }

    fn tokenize_line(&self, line: &str, state: u64, emit: &mut dyn FnMut(HighlightSpan)) -> u64 {
        FretTokenizer.tokenize_line(line, state, &mut |range, kind| {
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

impl LanguageGrammar for RustGrammar {
    fn id(&self) -> &'static str {
        "rust"
    }

    fn name(&self) -> &'static str {
        "Rust"
    }

    fn tokenize_line(
        &self,
        line: &str,
        mut state: u64,
        emit: &mut dyn FnMut(HighlightSpan),
    ) -> u64 {
        let b = line.as_bytes();
        let mut i = 0usize;
        while i < b.len() {
            let start = i;
            let rest = &b[i..];

            // Active multi-line raw string `r#*"..."#*`
            if state >= RUST_RAW_STRING {
                let hashes = (state - RUST_RAW_STRING) as usize;
                while i < b.len() {
                    i += 1;
                    if b[i - 1] == b'"'
                        && hashes <= b.len() - i
                        && b[i..i + hashes].iter().all(|&x| x == b'#')
                    {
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
                    if b[i..].starts_with(b"/*") {
                        state += 1;
                        i += 2;
                    } else if b[i..].starts_with(b"*/") {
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
                    if b[i..].starts_with(b"/*") {
                        state += 1;
                        i += 2;
                    } else if b[i..].starts_with(b"*/") {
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
                    match b[i] {
                        b'[' => depth += 1,
                        b']' => depth -= 1,
                        b'"' => {
                            i += 1;
                            while i < b.len() {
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
            if let Some((prefix_len, hashes)) = rust_raw_string_prefix(rest) {
                i += prefix_len;
                state = RUST_RAW_STRING + hashes as u64;
                while i < b.len() {
                    i += 1;
                    if b[i - 1] == b'"'
                        && hashes <= b.len() - i
                        && b[i..i + hashes].iter().all(|&x| x == b'#')
                    {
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
                        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
                        if ch_len > 1 {
                            valid_byte_char = false;
                        }
                        i += ch_len;
                    }
                } else if let Some(ch) = line.get(i..).and_then(|s| s.chars().next()) {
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
                if let Some(end) = rust_char_literal_end(line, i) {
                    i = end;
                    emit(HighlightSpan::new(start, i, Kind::String));
                } else if b
                    .get(i + 1)
                    .is_some_and(|&x| x.is_ascii_alphabetic() || x == b'_')
                {
                    i += 2;
                    while i < b.len() && is_ascii_ident(b[i]) {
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
                scan_rust_number(b, &mut i);
                emit(HighlightSpan::new(start, i, Kind::Number));
                continue;
            }

            // Identifiers, keywords, built-in types, macros
            if is_ascii_ident_start(c) {
                i += 1;
                while i < b.len() && is_ascii_ident(b[i]) {
                    i += 1;
                }
                let word = &line[start..i];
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
            while !line.is_char_boundary(i) {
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
}

fn rust_raw_string_prefix(rest: &[u8]) -> Option<(usize, usize)> {
    let lead = if rest.starts_with(b"br") || rest.starts_with(b"cr") {
        2
    } else if rest.starts_with(b"r") {
        1
    } else {
        return None;
    };
    let tail = &rest[lead..];
    let hashes = tail.iter().take_while(|&&c| c == b'#').count();
    if hashes <= 255 && tail.get(hashes) == Some(&b'"') {
        Some((lead + hashes + 1, hashes))
    } else {
        None
    }
}

fn rust_char_literal_end(line: &str, start: usize) -> Option<usize> {
    let after = line.get(start + 1..)?;
    if after.starts_with('\\') {
        let mut chars = after.char_indices();
        let _ = chars.next(); // '\'
        let (_, esc) = chars.next()?;
        if esc == 'u' {
            for (rel, ch) in chars {
                if ch == '\'' {
                    return Some(start + 1 + rel + 1);
                }
                if ch.is_ascii_whitespace() {
                    return None;
                }
            }
            return None;
        }
        for (rel, ch) in chars {
            if ch == '\'' {
                return Some(start + 1 + rel + 1);
            }
            if rel > 4 {
                return None;
            }
        }
        None
    } else {
        let mut chars = after.char_indices();
        let (_, ch) = chars.next()?;
        if ch == '\'' || ch == '\n' || ch == '\r' {
            return None;
        }
        let (close_rel, close) = chars.next()?;
        (close == '\'').then_some(start + 1 + close_rel + 1)
    }
}

fn scan_rust_number(b: &[u8], i: &mut usize) {
    if b[*i..].starts_with(b"0x")
        || b[*i..].starts_with(b"0X")
        || b[*i..].starts_with(b"0b")
        || b[*i..].starts_with(b"0B")
        || b[*i..].starts_with(b"0o")
        || b[*i..].starts_with(b"0O")
    {
        *i += 2;
        while *i < b.len() && (b[*i].is_ascii_hexdigit() || b[*i] == b'_') {
            *i += 1;
        }
    } else {
        while *i < b.len() && (b[*i].is_ascii_digit() || b[*i] == b'_') {
            *i += 1;
        }
        if b.get(*i) == Some(&b'.') && b.get(*i + 1).is_some_and(u8::is_ascii_digit) {
            *i += 1;
            while *i < b.len() && (b[*i].is_ascii_digit() || b[*i] == b'_') {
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
                    *i += 1;
                }
            }
        }
    }
    while *i < b.len() && is_ascii_ident(b[*i]) {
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

impl LanguageGrammar for JsonGrammar {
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

    fn tokenize_line(&self, line: &str, _state: u64, emit: &mut dyn FnMut(HighlightSpan)) -> u64 {
        let b = line.as_bytes();
        let mut i = 0usize;
        while i < b.len() {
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
                    i += 1;
                }
                if i == digits_start {
                    emit(HighlightSpan::new(start, i, Kind::DiagnosticError));
                    continue;
                }
                if b.get(i) == Some(&b'.') {
                    i += 1;
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if matches!(b.get(i), Some(b'e' | b'E')) {
                    i += 1;
                    if matches!(b.get(i), Some(b'+' | b'-')) {
                        i += 1;
                    }
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                emit(HighlightSpan::new(start, i, Kind::Number));
                continue;
            }
            if c.is_ascii_alphabetic() {
                i += 1;
                while i < b.len() && b[i].is_ascii_alphabetic() {
                    i += 1;
                }
                let kind = match &line[start..i] {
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
            while !line.is_char_boundary(i) {
                i += 1;
            }
            emit(HighlightSpan::new(start, i, Kind::DiagnosticError));
        }
        0
    }
}

// ============================================================================
// 4. WgslGrammar — Built-in zero-dependency streaming WGSL shader lexer
// ============================================================================

/// Built-in zero-dependency streaming grammar for WGSL shader modules.
#[derive(Debug, Default, Clone, Copy)]
pub struct WgslGrammar;

impl LanguageGrammar for WgslGrammar {
    fn id(&self) -> &'static str {
        "wgsl"
    }

    fn name(&self) -> &'static str {
        "WGSL"
    }

    fn tokenize_line(
        &self,
        line: &str,
        mut state: u64,
        emit: &mut dyn FnMut(HighlightSpan),
    ) -> u64 {
        let b = line.as_bytes();
        let mut i = 0usize;
        while i < b.len() {
            let start = i;
            let rest = &b[i..];

            if state > 0 {
                while i < b.len() {
                    if b[i..].starts_with(b"/*") {
                        state += 1;
                        i += 2;
                    } else if b[i..].starts_with(b"*/") {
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
                    if b[i..].starts_with(b"/*") {
                        state += 1;
                        i += 2;
                    } else if b[i..].starts_with(b"*/") {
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
                    i += 1;
                }
                emit(HighlightSpan::new(start, i, Kind::Directive));
                continue;
            }
            if c.is_ascii_digit() {
                scan_rust_number(b, &mut i);
                emit(HighlightSpan::new(start, i, Kind::Number));
                continue;
            }
            if is_ascii_ident_start(c) {
                i += 1;
                while i < b.len() && is_ascii_ident(b[i]) {
                    i += 1;
                }
                let word = &line[start..i];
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
            while !line.is_char_boundary(i) {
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

impl LanguageGrammar for PlainTextGrammar {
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

    fn extract_structural_folds_in_lines(
        &self,
        _rope: &Rope,
        _lines: Range<usize>,
    ) -> Vec<StructuralFold> {
        Vec::new()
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
