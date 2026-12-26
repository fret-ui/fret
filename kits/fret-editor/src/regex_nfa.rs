//! ReDoS-proof linear-time Thompson NFA / Pike VM regular expression engine.
//!
//! Pure Rust, `#![forbid(unsafe_code)]`, zero external dependencies, and guaranteed
//! `O(N * M)` worst-case time complexity (zero catastrophic backtracking).
//!
//! Supported syntax:
//! - Literals and escapes: `\d`, `\D`, `\w`, `\W`, `\s`, `\S`, `\n`, `\r`, `\t`, `\\`, and
//!   escaped meta-characters (`\.`, `\*`, `\+`, `\?`, `\(`, `\)`, `\[`, `\]`, `\{`, `\}`, `\|`, `\^`, `\$`).
//! - Wildcard `.` (matches any scalar except `\n` and `\r`).
//! - Character classes `[a-z0-9_]` and negated `[^...]` with escapes and ranges.
//! - Greedy & lazy quantifiers: `*`, `+`, `?`, `{m}`, `{m,}`, `{m,n}`, `*?`, `+?`, `??`, `{m,n}?`.
//! - Capturing groups `(...)` (up to 15 numbered groups + full match `$0`), non-capturing `(?:...)`,
//!   and alternation `|`.
//! - Anchors: `^`, `$`, `\b`, `\B`.
//! - Case-insensitive and whole-word options, plus capture replacement templates (`$0`, `$1`..`$9`,
//!   `${10}`, `$&`, `$$`).

use std::{fmt, ops::Range};

/// Maximum number of compiled NFA bytecode instructions (bounds compile memory and `M`).
pub const MAX_COMPILED_STATES: usize = 8_192;
/// Maximum number of capturing groups supported (including group 0 for the full match).
pub const MAX_CAPTURE_GROUPS: usize = 16;
const MAX_CAPTURE_SLOTS: usize = MAX_CAPTURE_GROUPS * 2;
const MAX_PARSE_DEPTH: usize = 64;
const UNSET_SLOT: usize = usize::MAX;

/// Compilation options for [`LinearRegex`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RegexOptions {
    /// When `false`, ASCII and Unicode lowercase folding is applied.
    pub case_sensitive: bool,
    /// When `true`, matches must start and end away from adjacent word characters.
    pub whole_word: bool,
}

impl RegexOptions {
    /// Creates regex options with explicit case sensitivity and whole-word matching.
    #[must_use]
    pub const fn new(case_sensitive: bool, whole_word: bool) -> Self {
        Self {
            case_sensitive,
            whole_word,
        }
    }
}

/// Syntax or resource-limit error returned when compiling a [`LinearRegex`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RegexError {
    /// Pattern was empty.
    EmptyPattern,
    /// Trailing `\` with no escaped character following it.
    TrailingBackslash {
        /// Byte offset of the backslash.
        offset: usize,
    },
    /// Unclosed `(` group.
    UnclosedParen {
        /// Byte offset of the opening `(`.
        offset: usize,
    },
    /// Stray `)` without a matching `(`.
    UnmatchedParen {
        /// Byte offset of the stray `)`.
        offset: usize,
    },
    /// Unclosed `[` character class.
    UnclosedCharClass {
        /// Byte offset of the opening `[`.
        offset: usize,
    },
    /// Reversed or malformed character range inside `[...]`.
    InvalidCharClass {
        /// Byte offset inside the class.
        offset: usize,
    },
    /// Quantifier (`*`, `+`, `?`, `{...}`) had no preceding atom.
    MissingQuantifierTarget {
        /// Byte offset of the quantifier.
        offset: usize,
    },
    /// Invalid `{m,n}` quantifier bounds or syntax.
    InvalidQuantifier {
        /// Byte offset of the `{`.
        offset: usize,
    },
    /// Unsupported `(?...)` group prefix.
    UnsupportedGroupSyntax {
        /// Byte offset of `(?`.
        offset: usize,
    },
    /// Exceeded maximum group nesting depth.
    NestingTooDeep,
    /// Pattern exceeded [`MAX_CAPTURE_GROUPS`].
    TooManyCaptures,
    /// Compiled NFA exceeded [`MAX_COMPILED_STATES`] (e.g. huge `{m,n}` repetition).
    PatternTooLarge,
}

impl fmt::Display for RegexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::EmptyPattern => f.write_str("regular expression pattern is empty"),
            Self::TrailingBackslash { offset } => {
                write!(f, "trailing backslash at byte {offset}")
            }
            Self::UnclosedParen { offset } => {
                write!(f, "unclosed group starting at byte {offset}")
            }
            Self::UnmatchedParen { offset } => {
                write!(f, "unmatched ')' at byte {offset}")
            }
            Self::UnclosedCharClass { offset } => {
                write!(f, "unclosed character class starting at byte {offset}")
            }
            Self::InvalidCharClass { offset } => {
                write!(f, "invalid character class range at byte {offset}")
            }
            Self::MissingQuantifierTarget { offset } => {
                write!(f, "quantifier has no preceding atom at byte {offset}")
            }
            Self::InvalidQuantifier { offset } => {
                write!(f, "invalid repetition quantifier at byte {offset}")
            }
            Self::UnsupportedGroupSyntax { offset } => {
                write!(f, "unsupported group syntax at byte {offset}")
            }
            Self::NestingTooDeep => f.write_str("regular expression group nesting too deep"),
            Self::TooManyCaptures => f.write_str("too many capturing groups (max 15)"),
            Self::PatternTooLarge => {
                write!(
                    f,
                    "compiled NFA exceeds state limit ({MAX_COMPILED_STATES})"
                )
            }
        }
    }
}

impl std::error::Error for RegexError {}

/// Submatch byte ranges returned by a [`LinearRegex`] match.
///
/// Group `0` is always the full match; groups `1..group_count()` correspond to `(...)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegexCaptures {
    slots: [usize; MAX_CAPTURE_SLOTS],
    group_count: usize,
}

impl RegexCaptures {
    /// Total number of capture groups including group `0` (full match).
    #[inline]
    #[must_use]
    pub const fn group_count(&self) -> usize {
        self.group_count
    }

    /// Full match byte range (group `0`).
    #[inline]
    #[must_use]
    pub fn full_match(&self) -> Range<usize> {
        self.get(0).unwrap_or(0..0)
    }

    /// Byte range for capture group `index`, or `None` if unmatched or out of bounds.
    #[inline]
    #[must_use]
    pub fn get(&self, index: usize) -> Option<Range<usize>> {
        if index >= self.group_count {
            return None;
        }
        let s = self.slots[index * 2];
        let e = self.slots[index * 2 + 1];
        (s != UNSET_SLOT && e != UNSET_SLOT && s <= e).then_some(s..e)
    }

    /// Expands a replacement template (`$0`, `$1`..`$9`, `${10}`, `$&`, `$$`) using `haystack`
    /// into `out`.
    pub fn expand_replacement(&self, haystack: &str, template: &str, out: &mut String) {
        let bytes = template.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] != b'$' {
                let start = i;
                while i < bytes.len() && bytes[i] != b'$' {
                    i += 1;
                }
                out.push_str(&template[start..i]);
                continue;
            }
            if i + 1 >= bytes.len() {
                out.push('$');
                break;
            }
            match bytes[i + 1] {
                b'$' => {
                    out.push('$');
                    i += 2;
                }
                b'&' => {
                    if let Some(r) = self.get(0)
                        && let Some(s) = haystack.get(r)
                    {
                        out.push_str(s);
                    }
                    i += 2;
                }
                d @ b'0'..=b'9' => {
                    let group = (d - b'0') as usize;
                    if let Some(r) = self.get(group)
                        && let Some(s) = haystack.get(r)
                    {
                        out.push_str(s);
                    }
                    i += 2;
                }
                b'{' => {
                    let mut j = i + 2;
                    let digits_start = j;
                    while j < bytes.len() && bytes[j].is_ascii_digit() {
                        j += 1;
                    }
                    if j > digits_start && bytes.get(j) == Some(&b'}') {
                        if let Ok(group) = template[digits_start..j].parse::<usize>()
                            && let Some(r) = self.get(group)
                            && let Some(s) = haystack.get(r)
                        {
                            out.push_str(s);
                        }
                        i = j + 1;
                    } else {
                        out.push('$');
                        i += 1;
                    }
                }
                _ => {
                    out.push('$');
                    i += 1;
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShorthandClass {
    Digit,
    NotDigit,
    Word,
    NotWord,
    Space,
    NotSpace,
}

impl ShorthandClass {
    #[inline]
    fn matches(self, ch: char) -> bool {
        match self {
            Self::Digit => ch.is_ascii_digit(),
            Self::NotDigit => !ch.is_ascii_digit(),
            Self::Word => is_regex_word_char(ch),
            Self::NotWord => !is_regex_word_char(ch),
            Self::Space => ch.is_whitespace(),
            Self::NotSpace => !ch.is_whitespace(),
        }
    }
}

#[inline]
fn is_regex_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CharClass {
    negated: bool,
    ranges: Vec<(char, char)>,
    shorthands: Vec<ShorthandClass>,
}

impl CharClass {
    fn matches(&self, ch: char, case_sensitive: bool) -> bool {
        let mut hit = self.shorthands.iter().any(|s| s.matches(ch));
        if !hit {
            if case_sensitive {
                hit = self.ranges.iter().any(|&(lo, hi)| ch >= lo && ch <= hi);
            } else {
                let lower = fold_char(ch);
                let upper = ch.to_uppercase().next().unwrap_or(ch);
                hit = self.ranges.iter().any(|&(lo, hi)| {
                    (ch >= lo && ch <= hi)
                        || (lower >= lo && lower <= hi)
                        || (upper >= lo && upper <= hi)
                });
            }
        }
        if self.negated { !hit } else { hit }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AssertKind {
    StartLine,
    EndLine,
    WordBoundary,
    NonWordBoundary,
    NotWordBefore,
    NotWordAfter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inst {
    Char { ch: char, case_sensitive: bool },
    Any,
    Shorthand(ShorthandClass),
    Class { id: usize, case_sensitive: bool },
    Assert(AssertKind),
    Split { primary: usize, secondary: usize },
    Jump(usize),
    Save(usize),
    Match,
}

#[derive(Debug, Clone)]
enum Ast {
    Empty,
    Char(char),
    Any,
    Shorthand(ShorthandClass),
    Class(CharClass),
    Assert(AssertKind),
    Concat(Vec<Ast>),
    Alt(Vec<Ast>),
    Repeat {
        inner: Box<Ast>,
        min: usize,
        max: Option<usize>,
        greedy: bool,
    },
    Group {
        capture: Option<usize>,
        inner: Box<Ast>,
    },
}

/// Reusable scratch buffers for [`LinearRegex`] matching (`0 B` steady-state allocations across
/// lines once warmed).
#[derive(Debug, Default, Clone)]
pub struct RegexScratch {
    curr: Vec<Thread>,
    next: Vec<Thread>,
    visited: Vec<u32>,
    generation: u32,
    dfs_stack: Vec<(usize, [usize; MAX_CAPTURE_SLOTS])>,
}

#[derive(Debug, Clone, Copy)]
struct Thread {
    pc: usize,
    slots: [usize; MAX_CAPTURE_SLOTS],
}

impl RegexScratch {
    /// Creates an empty scratch workspace that grows once and is reused across calls.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// Compiled ReDoS-proof Thompson NFA / Pike VM regular expression.
#[derive(Debug, Clone)]
pub struct LinearRegex {
    program: Vec<Inst>,
    classes: Vec<CharClass>,
    group_count: usize,
    options: RegexOptions,
}

impl LinearRegex {
    /// Compiles `pattern` with `options` into a bounded linear-time NFA bytecode program.
    pub fn compile(pattern: &str, options: RegexOptions) -> Result<Self, RegexError> {
        if pattern.is_empty() {
            return Err(RegexError::EmptyPattern);
        }
        let mut parser = Parser::new(pattern);
        let ast = parser.parse()?;
        let group_count = parser.next_capture;

        let mut compiler = Compiler {
            program: Vec::new(),
            classes: Vec::new(),
            case_sensitive: options.case_sensitive,
        };
        if options.whole_word {
            compiler.emit(Inst::Assert(AssertKind::NotWordBefore))?;
        }
        compiler.emit(Inst::Save(0))?;
        compiler.compile_ast(&ast)?;
        compiler.emit(Inst::Save(1))?;
        if options.whole_word {
            compiler.emit(Inst::Assert(AssertKind::NotWordAfter))?;
        }
        compiler.emit(Inst::Match)?;

        Ok(Self {
            program: compiler.program,
            classes: compiler.classes,
            group_count,
            options,
        })
    }

    /// Returns the number of compiled NFA bytecode instructions (`M` in `O(N * M)`).
    #[inline]
    #[must_use]
    pub fn state_count(&self) -> usize {
        self.program.len()
    }

    /// Returns the number of capture groups including group `0`.
    #[inline]
    #[must_use]
    pub const fn group_count(&self) -> usize {
        self.group_count
    }

    /// Returns the options this regex was compiled with.
    #[inline]
    #[must_use]
    pub const fn options(&self) -> RegexOptions {
        self.options
    }

    /// Finds the leftmost-first match starting at or after `start_byte` in `text`.
    #[must_use]
    pub fn find_at(&self, text: &str, start_byte: usize) -> Option<RegexCaptures> {
        let mut scratch = RegexScratch::new();
        self.find_at_with_scratch(text, start_byte, &mut scratch)
    }

    /// Finds the leftmost-first match starting at or after `start_byte` reusing `scratch`.
    #[must_use]
    pub fn find_at_with_scratch(
        &self,
        text: &str,
        start_byte: usize,
        scratch: &mut RegexScratch,
    ) -> Option<RegexCaptures> {
        if start_byte > text.len() || !text.is_char_boundary(start_byte) {
            return None;
        }
        let prog_len = self.program.len();
        if scratch.visited.len() < prog_len {
            scratch.visited.resize(prog_len, 0);
        }
        scratch.curr.clear();
        scratch.next.clear();

        let mut best: Option<[usize; MAX_CAPTURE_SLOTS]> = None;
        let mut prev_char = text[..start_byte].chars().next_back();
        let mut char_iter = text[start_byte..].char_indices();

        loop {
            let next_item = char_iter.next();
            let (pos, next_char) = match next_item {
                Some((rel, ch)) => (start_byte + rel, Some(ch)),
                None => (text.len(), None),
            };

            // Add a new start thread ONLY while no higher-priority earlier match has been found.
            if best.is_none() {
                let stamp = bump_gen(&mut scratch.generation, &mut scratch.visited);
                // Re-stamp already active curr PCs so the new start thread doesn't duplicate them.
                for t in &scratch.curr {
                    scratch.visited[t.pc] = stamp;
                }
                self.add_thread(
                    0,
                    [UNSET_SLOT; MAX_CAPTURE_SLOTS],
                    StepCtx {
                        pos,
                        prev_char,
                        next_char,
                        stamp,
                    },
                    true,
                    scratch,
                );
            }

            if scratch.curr.is_empty() {
                if next_char.is_none() || best.is_some() {
                    break;
                }
                prev_char = next_char;
                continue;
            }

            let next_stamp = bump_gen(&mut scratch.generation, &mut scratch.visited);
            scratch.next.clear();

            for i in 0..scratch.curr.len() {
                let thread = scratch.curr[i];
                match self.program[thread.pc] {
                    Inst::Match => {
                        // Leftmost-first priority: record this match and prune all lower-priority
                        // threads in `curr`, while keeping higher-priority threads already pushed
                        // into `next` alive so greedy matches can extend!
                        best = Some(thread.slots);
                        break;
                    }
                    Inst::Char { ch, case_sensitive } => {
                        if let Some(c) = next_char
                            && char_matches(c, ch, case_sensitive)
                        {
                            let after_pos = pos + c.len_utf8();
                            let after_char = text.get(after_pos..).and_then(|s| s.chars().next());
                            self.add_thread(
                                thread.pc + 1,
                                thread.slots,
                                StepCtx {
                                    pos: after_pos,
                                    prev_char: Some(c),
                                    next_char: after_char,
                                    stamp: next_stamp,
                                },
                                false,
                                scratch,
                            );
                        }
                    }
                    Inst::Any => {
                        if let Some(c) = next_char
                            && c != '\n'
                            && c != '\r'
                        {
                            let after_pos = pos + c.len_utf8();
                            let after_char = text.get(after_pos..).and_then(|s| s.chars().next());
                            self.add_thread(
                                thread.pc + 1,
                                thread.slots,
                                StepCtx {
                                    pos: after_pos,
                                    prev_char: Some(c),
                                    next_char: after_char,
                                    stamp: next_stamp,
                                },
                                false,
                                scratch,
                            );
                        }
                    }
                    Inst::Shorthand(sh) => {
                        if let Some(c) = next_char
                            && sh.matches(c)
                        {
                            let after_pos = pos + c.len_utf8();
                            let after_char = text.get(after_pos..).and_then(|s| s.chars().next());
                            self.add_thread(
                                thread.pc + 1,
                                thread.slots,
                                StepCtx {
                                    pos: after_pos,
                                    prev_char: Some(c),
                                    next_char: after_char,
                                    stamp: next_stamp,
                                },
                                false,
                                scratch,
                            );
                        }
                    }
                    Inst::Class { id, case_sensitive } => {
                        if let Some(c) = next_char
                            && self.classes[id].matches(c, case_sensitive)
                        {
                            let after_pos = pos + c.len_utf8();
                            let after_char = text.get(after_pos..).and_then(|s| s.chars().next());
                            self.add_thread(
                                thread.pc + 1,
                                thread.slots,
                                StepCtx {
                                    pos: after_pos,
                                    prev_char: Some(c),
                                    next_char: after_char,
                                    stamp: next_stamp,
                                },
                                false,
                                scratch,
                            );
                        }
                    }
                    Inst::Assert(_) | Inst::Split { .. } | Inst::Jump(_) | Inst::Save(_) => {}
                }
            }

            std::mem::swap(&mut scratch.curr, &mut scratch.next);
            if next_char.is_none() || (best.is_some() && scratch.curr.is_empty()) {
                break;
            }
            prev_char = next_char;
        }

        best.map(|slots| RegexCaptures {
            slots,
            group_count: self.group_count,
        })
    }

    /// Visits all non-overlapping matches in `text` using `scratch`, stopping early if `visit`
    /// returns `false`.
    pub fn find_all_with_scratch(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
        mut visit: impl FnMut(RegexCaptures) -> bool,
    ) {
        let mut cursor = 0usize;
        while cursor <= text.len() {
            let Some(caps) = self.find_at_with_scratch(text, cursor, scratch) else {
                break;
            };
            let range = caps.full_match();
            let keep_going = visit(caps);
            if !keep_going {
                break;
            }
            if range.end > range.start {
                cursor = range.end;
            } else if let Some(ch) = text.get(range.end..).and_then(|s| s.chars().next()) {
                cursor = range.end + ch.len_utf8();
            } else {
                break;
            }
        }
    }

    /// Convenience helper returning all non-overlapping matches in `text`.
    #[must_use]
    pub fn find_all(&self, text: &str) -> Vec<RegexCaptures> {
        let mut scratch = RegexScratch::new();
        let mut out = Vec::new();
        self.find_all_with_scratch(text, &mut scratch, |caps| {
            out.push(caps);
            true
        });
        out
    }

    fn add_thread(
        &self,
        start_pc: usize,
        start_slots: [usize; MAX_CAPTURE_SLOTS],
        ctx: StepCtx,
        into_curr: bool,
        scratch: &mut RegexScratch,
    ) {
        let list = if into_curr {
            &mut scratch.curr
        } else {
            &mut scratch.next
        };
        let visited = &mut scratch.visited;
        let dfs_stack = &mut scratch.dfs_stack;
        dfs_stack.clear();
        dfs_stack.push((start_pc, start_slots));
        while let Some((pc, mut slots)) = dfs_stack.pop() {
            if visited[pc] == ctx.stamp {
                continue;
            }
            visited[pc] = ctx.stamp;
            match self.program[pc] {
                Inst::Jump(target) => {
                    dfs_stack.push((target, slots));
                }
                Inst::Split { primary, secondary } => {
                    // Push secondary first so primary pops first (strict leftmost-first priority).
                    dfs_stack.push((secondary, slots));
                    dfs_stack.push((primary, slots));
                }
                Inst::Save(slot) => {
                    if slot < MAX_CAPTURE_SLOTS {
                        slots[slot] = ctx.pos;
                    }
                    dfs_stack.push((pc + 1, slots));
                }
                Inst::Assert(kind) => {
                    if eval_assert(kind, ctx.prev_char, ctx.next_char) {
                        dfs_stack.push((pc + 1, slots));
                    }
                }
                Inst::Char { .. }
                | Inst::Any
                | Inst::Shorthand(_)
                | Inst::Class { .. }
                | Inst::Match => {
                    list.push(Thread { pc, slots });
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct StepCtx {
    pos: usize,
    prev_char: Option<char>,
    next_char: Option<char>,
    stamp: u32,
}

#[inline]
fn bump_gen(generation: &mut u32, visited: &mut [u32]) -> u32 {
    if *generation == u32::MAX {
        visited.fill(0);
        *generation = 1;
    } else {
        *generation += 1;
    }
    *generation
}

#[inline]
fn fold_char(ch: char) -> char {
    if ch.is_ascii() {
        ch.to_ascii_lowercase()
    } else {
        ch.to_lowercase().next().unwrap_or(ch)
    }
}

#[inline]
fn char_matches(a: char, b: char, case_sensitive: bool) -> bool {
    if case_sensitive {
        a == b
    } else {
        fold_char(a) == fold_char(b)
    }
}

#[inline]
fn eval_assert(kind: AssertKind, prev_char: Option<char>, next_char: Option<char>) -> bool {
    match kind {
        AssertKind::StartLine => prev_char.is_none() || matches!(prev_char, Some('\n' | '\r')),
        AssertKind::EndLine => next_char.is_none() || matches!(next_char, Some('\n' | '\r')),
        AssertKind::WordBoundary => {
            prev_char.is_some_and(is_regex_word_char) != next_char.is_some_and(is_regex_word_char)
        }
        AssertKind::NonWordBoundary => {
            prev_char.is_some_and(is_regex_word_char) == next_char.is_some_and(is_regex_word_char)
        }
        AssertKind::NotWordBefore => !prev_char.is_some_and(is_regex_word_char),
        AssertKind::NotWordAfter => !next_char.is_some_and(is_regex_word_char),
    }
}

// ============================================================================
// Recursive-descent Regex Parser (bounded depth)
// ============================================================================

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    next_capture: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            next_capture: 1,
            depth: 0,
        }
    }

    fn parse(&mut self) -> Result<Ast, RegexError> {
        let ast = self.parse_alt()?;
        if self.pos < self.src.len() {
            return Err(RegexError::UnmatchedParen { offset: self.pos });
        }
        Ok(ast)
    }

    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn parse_alt(&mut self) -> Result<Ast, RegexError> {
        let mut branches = vec![self.parse_concat()?];
        while self.peek() == Some('|') {
            self.bump();
            branches.push(self.parse_concat()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap_or(Ast::Empty))
        } else {
            Ok(Ast::Alt(branches))
        }
    }

    fn parse_concat(&mut self) -> Result<Ast, RegexError> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ')' || ch == '|' {
                break;
            }
            let atom = self.parse_atom()?;
            let quantified = self.parse_quantifiers(atom)?;
            items.push(quantified);
        }
        match items.len() {
            0 => Ok(Ast::Empty),
            1 => Ok(items.pop().unwrap_or(Ast::Empty)),
            _ => Ok(Ast::Concat(items)),
        }
    }

    fn parse_atom(&mut self) -> Result<Ast, RegexError> {
        let offset = self.pos;
        let Some(ch) = self.bump() else {
            return Ok(Ast::Empty);
        };
        match ch {
            '.' => Ok(Ast::Any),
            '^' => Ok(Ast::Assert(AssertKind::StartLine)),
            '$' => Ok(Ast::Assert(AssertKind::EndLine)),
            '*' | '+' | '?' => Err(RegexError::MissingQuantifierTarget { offset }),
            '\\' => self.parse_escape(offset),
            '[' => self.parse_char_class(offset),
            '(' => self.parse_group(offset),
            '{' => {
                // Lone `{` at atom start without preceding atom is a literal `{` unless malformed.
                Ok(Ast::Char('{'))
            }
            other => Ok(Ast::Char(other)),
        }
    }

    fn parse_escape(&mut self, offset: usize) -> Result<Ast, RegexError> {
        let Some(esc) = self.bump() else {
            return Err(RegexError::TrailingBackslash { offset });
        };
        Ok(match esc {
            'd' => Ast::Shorthand(ShorthandClass::Digit),
            'D' => Ast::Shorthand(ShorthandClass::NotDigit),
            'w' => Ast::Shorthand(ShorthandClass::Word),
            'W' => Ast::Shorthand(ShorthandClass::NotWord),
            's' => Ast::Shorthand(ShorthandClass::Space),
            'S' => Ast::Shorthand(ShorthandClass::NotSpace),
            'b' => Ast::Assert(AssertKind::WordBoundary),
            'B' => Ast::Assert(AssertKind::NonWordBoundary),
            'n' => Ast::Char('\n'),
            'r' => Ast::Char('\r'),
            't' => Ast::Char('\t'),
            other => Ast::Char(other),
        })
    }

    fn parse_group(&mut self, open_offset: usize) -> Result<Ast, RegexError> {
        self.depth += 1;
        if self.depth > MAX_PARSE_DEPTH {
            return Err(RegexError::NestingTooDeep);
        }
        let capture = if self.peek() == Some('?') {
            let prefix_offset = self.pos;
            self.bump();
            match self.bump() {
                Some(':') => None,
                _ => {
                    return Err(RegexError::UnsupportedGroupSyntax {
                        offset: prefix_offset,
                    });
                }
            }
        } else {
            if self.next_capture >= MAX_CAPTURE_GROUPS {
                return Err(RegexError::TooManyCaptures);
            }
            let idx = self.next_capture;
            self.next_capture += 1;
            Some(idx)
        };
        let inner = self.parse_alt()?;
        if self.bump() != Some(')') {
            return Err(RegexError::UnclosedParen {
                offset: open_offset,
            });
        }
        self.depth -= 1;
        Ok(Ast::Group {
            capture,
            inner: Box::new(inner),
        })
    }

    fn parse_char_class(&mut self, open_offset: usize) -> Result<Ast, RegexError> {
        let negated = if self.peek() == Some('^') {
            self.bump();
            true
        } else {
            false
        };
        let mut ranges = Vec::new();
        let mut shorthands = Vec::new();
        let mut first = true;
        let mut closed = false;

        while let Some(ch) = self.peek() {
            if ch == ']' && !first {
                self.bump();
                closed = true;
                break;
            }
            first = false;
            let item_offset = self.pos;
            match self.parse_class_item(item_offset)? {
                ClassItem::Shorthand(sh) => shorthands.push(sh),
                ClassItem::Char(start_ch) => {
                    if self.peek() == Some('-') {
                        let save = self.pos;
                        self.bump(); // consume '-'
                        if self.peek() == Some(']') {
                            ranges.push((start_ch, start_ch));
                            ranges.push(('-', '-'));
                        } else if self.peek().is_some() {
                            let end_offset = self.pos;
                            match self.parse_class_item(end_offset)? {
                                ClassItem::Char(end_ch) => {
                                    if start_ch > end_ch {
                                        return Err(RegexError::InvalidCharClass {
                                            offset: item_offset,
                                        });
                                    }
                                    ranges.push((start_ch, end_ch));
                                }
                                ClassItem::Shorthand(_) => {
                                    self.pos = save;
                                    ranges.push((start_ch, start_ch));
                                }
                            }
                        }
                    } else {
                        ranges.push((start_ch, start_ch));
                    }
                }
            }
        }
        if !closed {
            return Err(RegexError::UnclosedCharClass {
                offset: open_offset,
            });
        }
        Ok(Ast::Class(CharClass {
            negated,
            ranges,
            shorthands,
        }))
    }

    fn parse_class_item(&mut self, offset: usize) -> Result<ClassItem, RegexError> {
        let Some(ch) = self.bump() else {
            return Err(RegexError::UnclosedCharClass { offset });
        };
        if ch != '\\' {
            return Ok(ClassItem::Char(ch));
        }
        let Some(esc) = self.bump() else {
            return Err(RegexError::TrailingBackslash { offset });
        };
        Ok(match esc {
            'd' => ClassItem::Shorthand(ShorthandClass::Digit),
            'D' => ClassItem::Shorthand(ShorthandClass::NotDigit),
            'w' => ClassItem::Shorthand(ShorthandClass::Word),
            'W' => ClassItem::Shorthand(ShorthandClass::NotWord),
            's' => ClassItem::Shorthand(ShorthandClass::Space),
            'S' => ClassItem::Shorthand(ShorthandClass::NotSpace),
            'n' => ClassItem::Char('\n'),
            'r' => ClassItem::Char('\r'),
            't' => ClassItem::Char('\t'),
            other => ClassItem::Char(other),
        })
    }

    fn parse_quantifiers(&mut self, mut atom: Ast) -> Result<Ast, RegexError> {
        while let Some(ch) = self.peek() {
            let (min, max) = match ch {
                '*' => {
                    self.bump();
                    (0, None)
                }
                '+' => {
                    self.bump();
                    (1, None)
                }
                '?' => {
                    self.bump();
                    (0, Some(1))
                }
                '{' => {
                    let q_offset = self.pos;
                    if let Some(bounds) = self.try_parse_counted_quantifier(q_offset)? {
                        bounds
                    } else {
                        break;
                    }
                }
                _ => break,
            };
            let greedy = if self.peek() == Some('?') {
                self.bump();
                false
            } else {
                true
            };
            atom = Ast::Repeat {
                inner: Box::new(atom),
                min,
                max,
                greedy,
            };
        }
        Ok(atom)
    }

    fn try_parse_counted_quantifier(
        &mut self,
        open_offset: usize,
    ) -> Result<Option<(usize, Option<usize>)>, RegexError> {
        let save = self.pos;
        self.bump(); // '{'
        let min_start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.bump();
        }
        if self.pos == min_start {
            self.pos = save;
            return Ok(None);
        }
        let min = self.src[min_start..self.pos]
            .parse::<usize>()
            .map_err(|_| RegexError::PatternTooLarge)?;
        match self.peek() {
            Some('}') => {
                self.bump();
                Ok(Some((min, Some(min))))
            }
            Some(',') => {
                self.bump();
                if self.peek() == Some('}') {
                    self.bump();
                    Ok(Some((min, None)))
                } else {
                    let max_start = self.pos;
                    while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                        self.bump();
                    }
                    if self.pos == max_start || self.bump() != Some('}') {
                        return Err(RegexError::InvalidQuantifier {
                            offset: open_offset,
                        });
                    }
                    let max = self.src[max_start..self.pos - 1]
                        .parse::<usize>()
                        .map_err(|_| RegexError::PatternTooLarge)?;
                    if max < min {
                        return Err(RegexError::InvalidQuantifier {
                            offset: open_offset,
                        });
                    }
                    Ok(Some((min, Some(max))))
                }
            }
            _ => Err(RegexError::InvalidQuantifier {
                offset: open_offset,
            }),
        }
    }
}

enum ClassItem {
    Char(char),
    Shorthand(ShorthandClass),
}

// ============================================================================
// AST -> Flat Pike VM Bytecode Compiler
// ============================================================================

struct Compiler {
    program: Vec<Inst>,
    classes: Vec<CharClass>,
    case_sensitive: bool,
}

impl Compiler {
    fn emit(&mut self, inst: Inst) -> Result<usize, RegexError> {
        if self.program.len() >= MAX_COMPILED_STATES {
            return Err(RegexError::PatternTooLarge);
        }
        let idx = self.program.len();
        self.program.push(inst);
        Ok(idx)
    }

    fn compile_ast(&mut self, ast: &Ast) -> Result<(), RegexError> {
        match ast {
            Ast::Empty => Ok(()),
            Ast::Char(ch) => {
                self.emit(Inst::Char {
                    ch: *ch,
                    case_sensitive: self.case_sensitive,
                })?;
                Ok(())
            }
            Ast::Any => {
                self.emit(Inst::Any)?;
                Ok(())
            }
            Ast::Shorthand(sh) => {
                self.emit(Inst::Shorthand(*sh))?;
                Ok(())
            }
            Ast::Class(class) => {
                let id = self.classes.len();
                self.classes.push(class.clone());
                self.emit(Inst::Class {
                    id,
                    case_sensitive: self.case_sensitive,
                })?;
                Ok(())
            }
            Ast::Assert(kind) => {
                self.emit(Inst::Assert(*kind))?;
                Ok(())
            }
            Ast::Concat(items) => {
                for item in items {
                    self.compile_ast(item)?;
                }
                Ok(())
            }
            Ast::Group { capture, inner } => {
                if let Some(group) = capture {
                    self.emit(Inst::Save(group * 2))?;
                    self.compile_ast(inner)?;
                    self.emit(Inst::Save(group * 2 + 1))?;
                } else {
                    self.compile_ast(inner)?;
                }
                Ok(())
            }
            Ast::Alt(branches) => {
                if branches.is_empty() {
                    return Ok(());
                }
                let mut end_jumps = Vec::with_capacity(branches.len());
                for (idx, branch) in branches.iter().enumerate() {
                    let is_last = idx + 1 == branches.len();
                    if is_last {
                        self.compile_ast(branch)?;
                    } else {
                        let split_pc = self.emit(Inst::Split {
                            primary: 0,
                            secondary: 0,
                        })?;
                        let branch_start = self.program.len();
                        self.compile_ast(branch)?;
                        let jump_pc = self.emit(Inst::Jump(0))?;
                        end_jumps.push(jump_pc);
                        let next_branch = self.program.len();
                        self.program[split_pc] = Inst::Split {
                            primary: branch_start,
                            secondary: next_branch,
                        };
                    }
                }
                let end_pc = self.program.len();
                for jump_pc in end_jumps {
                    self.program[jump_pc] = Inst::Jump(end_pc);
                }
                Ok(())
            }
            Ast::Repeat {
                inner,
                min,
                max,
                greedy,
            } => {
                // Guard excessive bounded expansion early before allocating states.
                let fixed_copies = (*min).saturating_add(max.map_or(0, |m| m.saturating_sub(*min)));
                if fixed_copies > MAX_COMPILED_STATES {
                    return Err(RegexError::PatternTooLarge);
                }
                for _ in 0..*min {
                    self.compile_ast(inner)?;
                }
                match max {
                    Some(max_n) => {
                        let optional = max_n.saturating_sub(*min);
                        for _ in 0..optional {
                            let split_pc = self.emit(Inst::Split {
                                primary: 0,
                                secondary: 0,
                            })?;
                            let body_pc = self.program.len();
                            self.compile_ast(inner)?;
                            let after_pc = self.program.len();
                            self.program[split_pc] = if *greedy {
                                Inst::Split {
                                    primary: body_pc,
                                    secondary: after_pc,
                                }
                            } else {
                                Inst::Split {
                                    primary: after_pc,
                                    secondary: body_pc,
                                }
                            };
                        }
                    }
                    None => {
                        let split_pc = self.emit(Inst::Split {
                            primary: 0,
                            secondary: 0,
                        })?;
                        let body_pc = self.program.len();
                        self.compile_ast(inner)?;
                        self.emit(Inst::Jump(split_pc))?;
                        let after_pc = self.program.len();
                        self.program[split_pc] = if *greedy {
                            Inst::Split {
                                primary: body_pc,
                                secondary: after_pc,
                            }
                        } else {
                            Inst::Split {
                                primary: after_pc,
                                secondary: body_pc,
                            }
                        };
                    }
                }
                Ok(())
            }
        }
    }
}
