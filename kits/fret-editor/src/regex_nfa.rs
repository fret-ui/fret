//! ReDoS-proof linear-time Thompson NFA / Pike VM regular expression engine.
//!
//! Pure Rust, `#![forbid(unsafe_code)]`, zero external dependencies, and guaranteed
//! `O(N * M)` worst-case time complexity (zero catastrophic backtracking), with dead-state
//! memoization so full-document `find_all` enumeration also remains linear even on ambiguous
//! alternations such as `a.*b|a`.
//!
//! Supported syntax:
//! - Literals and escapes: `\d`, `\D`, `\w`, `\W`, `\s`, `\S`, `\n`, `\r`, `\t`, `\\`, and
//!   escaped meta-characters (`\.`, `\*`, `\+`, `\?`, `\(`, `\)`, `\[`, `\]`, `\{`, `\}`, `\|`, `\^`, `\$`).
//! - Note: `\w` / `\b` follow standard ASCII regex word semantics (`[A-Za-z0-9_]`), whereas
//!   [`RegexOptions::whole_word`] uses the editor's Unicode word boundary predicate matching
//!   literal [`crate::SearchOptions::whole_word`].
//! - Wildcard `.` (matches any scalar except `\n` and `\r`).
//! - Character classes `[a-z0-9_]` and negated `[^...]` with escapes and ranges.
//! - Greedy & lazy quantifiers: `*`, `+`, `?`, `{m}`, `{m,}`, `{m,n}`, `*?`, `+?`, `??`, `{m,n}?`.
//! - Capturing groups `(...)` (up to 15 numbered groups + full match `$0`), non-capturing `(?:...)`,
//!   and alternation `|`.
//! - Anchors: `^`, `$`, `\b`, `\B` (excluding CRLF interiors `\r|\n` from `^`/`$`).
//! - Case-insensitive and whole-word options, plus capture replacement templates (`$0`, `$1`..`$9`,
//!   `${10}`, `$&`, `$$`).

use std::{fmt, ops::Range};

use crate::selection::is_word_char as is_unicode_word_char;

/// Maximum raw pattern length in UTF-8 bytes accepted by [`LinearRegex::compile`].
pub const MAX_PATTERN_BYTES: usize = 16 * 1024;
/// Maximum number of compiled NFA bytecode instructions (bounds compile memory and `M`).
pub const MAX_COMPILED_STATES: usize = 8_192;
/// Maximum number of AST nodes allowed during parsing.
pub const MAX_AST_NODES: usize = 4_096;
/// Maximum total normalized range/shorthand entries across all character classes in one regex.
pub const MAX_TOTAL_CLASS_ENTRIES: usize = 8_192;
/// Maximum compiler AST visit operations (guards nested zero-width/empty repeat blowup).
pub const MAX_COMPILE_VISITS: usize = 32_768;
/// Maximum number of capturing groups supported (including group 0 for the full match).
pub const MAX_CAPTURE_GROUPS: usize = 16;
const MAX_CAPTURE_SLOTS: usize = MAX_CAPTURE_GROUPS * 2;
const MAX_PARSE_DEPTH: usize = 64;
const UNSET_SLOT: usize = usize::MAX;
/// Upper bound on dead-state memoization bitset (~1 MiB) before falling back to step budgeting.
const MAX_DEAD_BITS: usize = 8_000_000;
/// Default safety step ceiling for unmemoized huge-haystack regex scans.
const DEFAULT_MAX_STEPS: usize = 16_000_000;

/// Compilation options for [`LinearRegex`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RegexOptions {
    /// When `false`, ASCII and Unicode lowercase folding is applied.
    pub case_sensitive: bool,
    /// When `true`, matches must start and end away from adjacent Unicode word characters
    /// (unified with literal [`crate::SearchOptions::whole_word`]).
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
    /// Invalid `{m,n}` quantifier bounds, syntax, or chained repeat quantifiers.
    InvalidQuantifier {
        /// Byte offset of the offending quantifier.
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
    /// Pattern exceeded compile byte, AST node, class entry, visit, or NFA state limits.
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
                    "compiled NFA exceeds safety limits (max {MAX_COMPILED_STATES} states)"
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
            Self::Word => is_regex_ascii_word(ch),
            Self::NotWord => !is_regex_ascii_word(ch),
            Self::Space => ch.is_whitespace(),
            Self::NotSpace => !ch.is_whitespace(),
        }
    }

    #[inline]
    fn can_match_newline(self) -> bool {
        matches!(self, Self::Space | Self::NotDigit | Self::NotWord)
    }
}

#[inline]
fn is_regex_ascii_word(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CharClass {
    negated: bool,
    ranges: Vec<(char, char)>,
    shorthands: Vec<ShorthandClass>,
}

impl CharClass {
    fn normalize(&mut self) {
        self.shorthands.sort_unstable();
        self.shorthands.dedup();
        if self.ranges.len() > 1 {
            self.ranges.sort_unstable();
            let mut merged: Vec<(char, char)> = Vec::with_capacity(self.ranges.len());
            for &(lo, hi) in &self.ranges {
                if let Some(last) = merged.last_mut()
                    && (lo as u32) <= (last.1 as u32).saturating_add(1)
                {
                    if hi > last.1 {
                        last.1 = hi;
                    }
                    continue;
                }
                merged.push((lo, hi));
            }
            self.ranges = merged;
        }
    }

    #[inline]
    fn entry_count(&self) -> usize {
        self.ranges.len().saturating_add(self.shorthands.len())
    }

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

    fn can_match_newline(&self) -> bool {
        self.matches('\n', true) || self.matches('\r', true)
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
    Class(u32),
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
    dead_bits: Vec<u64>,
    dead_cols: usize,
    dead_active: bool,
    trial_entries: Vec<(usize, usize)>,
    last_steps: usize,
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

    /// Pre-warms scratch vector capacities for steady-state `0 B` regex searches.
    pub fn prewarm(&mut self, max_states: usize) {
        if self.curr.capacity() < max_states {
            self.curr.reserve(max_states - self.curr.len());
        }
        if self.next.capacity() < max_states {
            self.next.reserve(max_states - self.next.len());
        }
        if self.visited.capacity() < max_states {
            self.visited.reserve(max_states - self.visited.len());
        }
        if self.dfs_stack.capacity() < max_states {
            self.dfs_stack.reserve(max_states - self.dfs_stack.len());
        }
    }

    /// Number of Pike VM thread steps executed during the most recent `find_at` or `find_all` call.
    #[inline]
    #[must_use]
    pub const fn last_step_count(&self) -> usize {
        self.last_steps
    }

    fn init_dead_table(&mut self, text_len: usize, prog_len: usize) {
        self.dead_cols = prog_len;
        let total_bits = text_len.saturating_add(1).saturating_mul(prog_len);
        if total_bits > 0 && total_bits <= MAX_DEAD_BITS {
            let words = total_bits.div_ceil(64);
            if self.dead_bits.len() < words {
                self.dead_bits.resize(words, 0);
            }
            self.dead_bits[..words].fill(0);
            self.dead_active = true;
        } else {
            self.dead_active = false;
        }
    }

    #[inline]
    fn is_dead(&self, pos: usize, pc: usize) -> bool {
        if !self.dead_active {
            return false;
        }
        let bit = pos.saturating_mul(self.dead_cols).saturating_add(pc);
        let word = bit >> 6;
        let mask = 1u64 << (bit & 63);
        self.dead_bits.get(word).is_some_and(|&w| (w & mask) != 0)
    }

    #[inline]
    fn commit_trial_dead(&mut self) {
        if !self.dead_active {
            self.trial_entries.clear();
            return;
        }
        let cols = self.dead_cols;
        for &(pos, pc) in &self.trial_entries {
            let bit = pos.saturating_mul(cols).saturating_add(pc);
            let word = bit >> 6;
            if let Some(slot) = self.dead_bits.get_mut(word) {
                *slot |= 1u64 << (bit & 63);
            }
        }
        self.trial_entries.clear();
    }
}

/// Compiled ReDoS-proof Thompson NFA / Pike VM regular expression.
#[derive(Debug, Clone)]
pub struct LinearRegex {
    program: Vec<Inst>,
    classes: Vec<CharClass>,
    group_count: usize,
    options: RegexOptions,
    can_match_newline: bool,
}

impl LinearRegex {
    /// Compiles `pattern` with `options` into a bounded linear-time NFA bytecode program.
    pub fn compile(pattern: &str, options: RegexOptions) -> Result<Self, RegexError> {
        if pattern.is_empty() {
            return Err(RegexError::EmptyPattern);
        }
        if pattern.len() > MAX_PATTERN_BYTES {
            return Err(RegexError::PatternTooLarge);
        }
        let mut parser = Parser::new(pattern);
        let ast = parser.parse()?;
        let group_count = parser.next_capture;

        let mut compiler = Compiler {
            program: Vec::new(),
            classes: parser.classes,
            case_sensitive: options.case_sensitive,
            visits: 0,
            can_match_newline: false,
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
            can_match_newline: compiler.can_match_newline,
        })
    }

    /// Returns the number of compiled NFA bytecode instructions (`M` in `O(N * M)`).
    #[inline]
    #[must_use]
    pub fn state_count(&self) -> usize {
        self.program.len()
    }

    /// Returns the number of normalized unique character classes stored by this regex.
    #[inline]
    #[must_use]
    pub fn char_class_count(&self) -> usize {
        self.classes.len()
    }

    /// Returns whether this pattern is capable of matching across `\n` or `\r` line breaks.
    #[inline]
    #[must_use]
    pub const fn can_match_newline(&self) -> bool {
        self.can_match_newline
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
        scratch.dead_active = false;
        scratch.last_steps = 0;
        let mut budget = DEFAULT_MAX_STEPS;
        self.find_at_internal(text, start_byte, scratch, &mut budget)
    }

    fn find_at_internal(
        &self,
        text: &str,
        start_byte: usize,
        scratch: &mut RegexScratch,
        step_budget: &mut usize,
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
        scratch.trial_entries.clear();

        let mut best: Option<[usize; MAX_CAPTURE_SLOTS]> = None;
        let mut prev_char = text[..start_byte].chars().next_back();
        let mut char_iter = text[start_byte..].char_indices();
        let mut exhausted_budget = false;

        loop {
            let next_item = char_iter.next();
            let (pos, next_char) = match next_item {
                Some((rel, ch)) => (start_byte + rel, Some(ch)),
                None => (text.len(), None),
            };

            if best.is_none() {
                let stamp = bump_gen(&mut scratch.generation, &mut scratch.visited);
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
                        record_trial: scratch.dead_active,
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
                if *step_budget == 0 {
                    exhausted_budget = true;
                    break;
                }
                *step_budget -= 1;
                scratch.last_steps = scratch.last_steps.saturating_add(1);

                let thread = scratch.curr[i];
                if scratch.dead_active && best.is_some() {
                    scratch.trial_entries.push((pos, thread.pc));
                }
                match self.program[thread.pc] {
                    Inst::Match => {
                        best = Some(thread.slots);
                        // Any trial states before this winning match might not be dead; clear and
                        // only record surviving higher-priority threads from here onward.
                        scratch.trial_entries.clear();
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
                                    record_trial: scratch.dead_active,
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
                                    record_trial: scratch.dead_active,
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
                                    record_trial: scratch.dead_active,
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
                                    record_trial: scratch.dead_active,
                                },
                                false,
                                scratch,
                            );
                        }
                    }
                    Inst::Assert(_) | Inst::Split { .. } | Inst::Jump(_) | Inst::Save(_) => {}
                }
            }

            if exhausted_budget {
                scratch.trial_entries.clear();
                break;
            }

            std::mem::swap(&mut scratch.curr, &mut scratch.next);
            if next_char.is_none() || (best.is_some() && scratch.curr.is_empty()) {
                break;
            }
            prev_char = next_char;
        }

        // Only commit dead-state memoization when higher-priority threads ran cleanly to death.
        if !exhausted_budget {
            scratch.commit_trial_dead();
        }

        best.map(|slots| RegexCaptures {
            slots,
            group_count: self.group_count,
        })
    }

    /// Visits all non-overlapping matches in `text` using `scratch`, stopping early if `visit`
    /// returns `false`.
    ///
    /// Uses sound dead-state memoization across successive restarts so ambiguous alternations
    /// (e.g. `a.*b|a` across 50,000 `'a'`s) run in strictly linear `O(N * M)` time.
    pub fn find_all_with_scratch(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
        visit: impl FnMut(RegexCaptures) -> bool,
    ) {
        self.find_all_bounded_with_scratch(text, scratch, DEFAULT_MAX_STEPS, visit);
    }

    /// Like [`Self::find_all_with_scratch`] with an explicit Pike VM step budget.
    pub fn find_all_bounded_with_scratch(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
        mut step_budget: usize,
        mut visit: impl FnMut(RegexCaptures) -> bool,
    ) {
        scratch.last_steps = 0;
        scratch.init_dead_table(text.len(), self.program.len());
        let mut cursor = 0usize;
        while cursor <= text.len() && step_budget > 0 {
            let Some(caps) = self.find_at_internal(text, cursor, scratch, &mut step_budget) else {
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
                // Advance past `\r\n` atomically on zero-width match so we never split CRLF.
                if ch == '\r' && text.as_bytes().get(range.end + 1) == Some(&b'\n') {
                    cursor = range.end + 2;
                } else {
                    cursor = range.end + ch.len_utf8();
                }
            } else {
                break;
            }
        }
        scratch.dead_active = false;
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
        if scratch.is_dead(ctx.pos, start_pc) {
            return;
        }
        let dead_active = scratch.dead_active;
        let dead_cols = scratch.dead_cols;
        let dead_bits = &scratch.dead_bits;
        let list = if into_curr {
            &mut scratch.curr
        } else {
            &mut scratch.next
        };
        let visited = &mut scratch.visited;
        let dfs_stack = &mut scratch.dfs_stack;
        let trial_entries = &mut scratch.trial_entries;

        dfs_stack.clear();
        dfs_stack.push((start_pc, start_slots));
        while let Some((pc, mut slots)) = dfs_stack.pop() {
            if visited[pc] == ctx.stamp {
                continue;
            }
            if dead_active {
                let bit = ctx.pos.saturating_mul(dead_cols).saturating_add(pc);
                if dead_bits
                    .get(bit >> 6)
                    .is_some_and(|&w| (w & (1u64 << (bit & 63))) != 0)
                {
                    continue;
                }
            }
            visited[pc] = ctx.stamp;
            if ctx.record_trial {
                trial_entries.push((ctx.pos, pc));
            }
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
    record_trial: bool,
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
        // Exclude CRLF interior (`\r|\n`) from matching `^` or `$`.
        AssertKind::StartLine => {
            prev_char.is_none()
                || prev_char == Some('\n')
                || (prev_char == Some('\r') && next_char != Some('\n'))
        }
        AssertKind::EndLine => {
            next_char.is_none()
                || next_char == Some('\r')
                || (next_char == Some('\n') && prev_char != Some('\r'))
        }
        AssertKind::WordBoundary => {
            prev_char.is_some_and(is_regex_ascii_word) != next_char.is_some_and(is_regex_ascii_word)
        }
        AssertKind::NonWordBoundary => {
            prev_char.is_some_and(is_regex_ascii_word) == next_char.is_some_and(is_regex_ascii_word)
        }
        // `whole_word` option matches Unicode word semantics consistently with literal search.
        AssertKind::NotWordBefore => !prev_char.is_some_and(is_unicode_word_char),
        AssertKind::NotWordAfter => !next_char.is_some_and(is_unicode_word_char),
    }
}

// ============================================================================
// Recursive-descent Regex Parser (strict depth, AST node & char-class budgets)
// ============================================================================

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    next_capture: usize,
    depth: usize,
    ast_nodes: usize,
    classes: Vec<CharClass>,
    total_class_entries: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            next_capture: 1,
            depth: 0,
            ast_nodes: 0,
            classes: Vec::new(),
            total_class_entries: 0,
        }
    }

    fn charge_node(&mut self) -> Result<(), RegexError> {
        self.ast_nodes = self.ast_nodes.saturating_add(1);
        if self.ast_nodes > MAX_AST_NODES {
            return Err(RegexError::PatternTooLarge);
        }
        Ok(())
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
            self.charge_node()?;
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
            let quantified = self.parse_optional_quantifier(atom)?;
            if !matches!(quantified, Ast::Empty) {
                items.push(quantified);
            }
        }
        match items.len() {
            0 => Ok(Ast::Empty),
            1 => Ok(items.pop().unwrap_or(Ast::Empty)),
            _ => {
                self.charge_node()?;
                Ok(Ast::Concat(items))
            }
        }
    }

    fn parse_atom(&mut self) -> Result<Ast, RegexError> {
        let offset = self.pos;
        let Some(ch) = self.bump() else {
            return Ok(Ast::Empty);
        };
        match ch {
            '.' => {
                self.charge_node()?;
                Ok(Ast::Any)
            }
            '^' => {
                self.charge_node()?;
                Ok(Ast::Assert(AssertKind::StartLine))
            }
            '$' => {
                self.charge_node()?;
                Ok(Ast::Assert(AssertKind::EndLine))
            }
            '*' | '+' | '?' => Err(RegexError::MissingQuantifierTarget { offset }),
            '\\' => self.parse_escape(offset),
            '[' => self.parse_char_class(offset),
            '(' => self.parse_group(offset),
            '{' => {
                self.charge_node()?;
                Ok(Ast::Char('{'))
            }
            other => {
                self.charge_node()?;
                Ok(Ast::Char(other))
            }
        }
    }

    fn parse_escape(&mut self, offset: usize) -> Result<Ast, RegexError> {
        let Some(esc) = self.bump() else {
            return Err(RegexError::TrailingBackslash { offset });
        };
        self.charge_node()?;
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
        // Collapse empty non-capturing groups so `(?:)` cannot amplify nested repeat budgets.
        if capture.is_none() && matches!(inner, Ast::Empty) {
            return Ok(Ast::Empty);
        }
        self.charge_node()?;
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
            if ranges.len().saturating_add(shorthands.len()) > MAX_TOTAL_CLASS_ENTRIES {
                return Err(RegexError::PatternTooLarge);
            }
        }
        if !closed {
            return Err(RegexError::UnclosedCharClass {
                offset: open_offset,
            });
        }
        let mut class = CharClass {
            negated,
            ranges,
            shorthands,
        };
        class.normalize();
        self.total_class_entries = self.total_class_entries.saturating_add(class.entry_count());
        if self.total_class_entries > MAX_TOTAL_CLASS_ENTRIES {
            return Err(RegexError::PatternTooLarge);
        }
        self.charge_node()?;
        let id = u32::try_from(self.classes.len()).map_err(|_| RegexError::PatternTooLarge)?;
        self.classes.push(class);
        Ok(Ast::Class(id))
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

    /// Parses at most ONE quantifier (`*`, `+`, `?`, `{m,n}`) plus optional lazy `?`,
    /// rejecting stacked/chained repeat quantifiers such as `a**`, `a+*`, or `a{2}{3}`.
    fn parse_optional_quantifier(&mut self, atom: Ast) -> Result<Ast, RegexError> {
        let q_offset = self.pos;
        let Some(ch) = self.peek() else {
            return Ok(atom);
        };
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
                if let Some(bounds) = self.try_parse_counted_quantifier(q_offset)? {
                    bounds
                } else {
                    return Ok(atom);
                }
            }
            _ => return Ok(atom),
        };
        let greedy = if self.peek() == Some('?') {
            self.bump();
            false
        } else {
            true
        };
        // Reject chained repeat quantifiers immediately (prevents exponential AST depth/expansion).
        if let Some(next) = self.peek() {
            let next_offset = self.pos;
            if matches!(next, '*' | '+' | '?') {
                return Err(RegexError::InvalidQuantifier {
                    offset: next_offset,
                });
            }
            if next == '{' && self.looks_like_counted_quantifier() {
                return Err(RegexError::InvalidQuantifier {
                    offset: next_offset,
                });
            }
        }
        if matches!(atom, Ast::Empty) {
            return Ok(Ast::Empty);
        }
        self.charge_node()?;
        Ok(Ast::Repeat {
            inner: Box::new(atom),
            min,
            max,
            greedy,
        })
    }

    fn looks_like_counted_quantifier(&self) -> bool {
        let rest = &self.src[self.pos..];
        let mut chars = rest.chars();
        if chars.next() != Some('{') {
            return false;
        }
        chars.next().is_some_and(|c| c.is_ascii_digit())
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
// AST -> Flat Pike VM Bytecode Compiler (shared ClassId + visit budget)
// ============================================================================

struct Compiler {
    program: Vec<Inst>,
    classes: Vec<CharClass>,
    case_sensitive: bool,
    visits: usize,
    can_match_newline: bool,
}

impl Compiler {
    fn charge_visit(&mut self) -> Result<(), RegexError> {
        self.visits = self.visits.saturating_add(1);
        if self.visits > MAX_COMPILE_VISITS {
            return Err(RegexError::PatternTooLarge);
        }
        Ok(())
    }

    fn emit(&mut self, inst: Inst) -> Result<usize, RegexError> {
        if self.program.len() >= MAX_COMPILED_STATES {
            return Err(RegexError::PatternTooLarge);
        }
        let idx = self.program.len();
        self.program.push(inst);
        Ok(idx)
    }

    fn compile_ast(&mut self, ast: &Ast) -> Result<(), RegexError> {
        self.charge_visit()?;
        match ast {
            Ast::Empty => Ok(()),
            Ast::Char(ch) => {
                if matches!(ch, '\n' | '\r') {
                    self.can_match_newline = true;
                }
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
                if sh.can_match_newline() {
                    self.can_match_newline = true;
                }
                self.emit(Inst::Shorthand(*sh))?;
                Ok(())
            }
            Ast::Class(class_id) => {
                let id = *class_id as usize;
                if self.classes[id].can_match_newline() {
                    self.can_match_newline = true;
                }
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
