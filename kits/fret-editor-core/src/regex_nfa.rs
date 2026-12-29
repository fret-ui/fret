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
//! - Case-insensitive (also via a leading `(?i)`) and whole-word options, plus capture replacement templates (`$0`, `$1`..`$9`,
//!   `${10}`, `$&`, `$$`).

use std::{fmt, ops::Range};

use crate::selection::is_word_char as is_unicode_word_char;
use crate::{Rope, StepBudget};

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
/// Maximum bitset covering unresolved read-ahead, independent of document length.
const MAX_DEAD_BITS: usize = 8_000_000;
/// Total work allowance across all resumptions and matches in a single scan.
pub(crate) const DEFAULT_MAX_STEPS: usize = 16_000_000;
const MAX_TRIAL_ENTRIES: usize = 1_000_000;

/// Terminal status of a search, or the reason enumeration paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum ScanOutcome {
    /// The entire requested range was enumerated.
    #[default]
    Complete,
    /// The visitor stopped or an incremental scan reached its batch boundary.
    Stopped,
    /// A global safety limit was exhausted. No tentative match was emitted.
    BudgetExceeded,
    /// The input range or originating snapshot was invalidated.
    Cancelled,
}

impl ScanOutcome {
    /// Whether the requested range was enumerated in full.
    #[must_use]
    pub const fn is_complete(self) -> bool {
        matches!(self, Self::Complete)
    }
}

/// Compilation options for [`LinearRegex`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RegexOptions {
    /// When `false`, compare scalar case keys without truncating Unicode expansions.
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
        self.visit_replacement(template, |piece| {
            match piece {
                ReplacementPiece::Text(text) => out.push_str(text),
                ReplacementPiece::Capture(r) => out.push_str(haystack.get(r).unwrap_or_default()),
            }
            Some(())
        });
    }

    /// Expands a template from absolute capture offsets in the original rope snapshot.
    pub fn expand_rope_replacement(&self, rope: &Rope, template: &str, out: &mut String) {
        self.visit_replacement(template, |piece| {
            match piece {
                ReplacementPiece::Text(text) => out.push_str(text),
                ReplacementPiece::Capture(r) => {
                    let _ = rope.write_range_to(r, out);
                }
            }
            Some(())
        });
    }

    pub(crate) fn replacement_len(&self, template: &str, limit: usize) -> Option<usize> {
        let mut len = 0usize;
        self.visit_replacement(template, |piece| {
            len = len.checked_add(match piece {
                ReplacementPiece::Text(text) => text.len(),
                ReplacementPiece::Capture(r) => r.len(),
            })?;
            (len <= limit).then_some(())
        })?;
        Some(len)
    }

    fn visit_replacement(
        &self,
        template: &str,
        mut append: impl FnMut(ReplacementPiece<'_>) -> Option<()>,
    ) -> Option<()> {
        let bytes = template.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] != b'$' {
                let start = i;
                while i < bytes.len() && bytes[i] != b'$' {
                    i += 1;
                }
                append(ReplacementPiece::Text(&template[start..i]))?;
                continue;
            }
            if i + 1 >= bytes.len() {
                append(ReplacementPiece::Text("$"))?;
                break;
            }
            match bytes[i + 1] {
                b'$' => {
                    append(ReplacementPiece::Text("$"))?;
                    i += 2;
                }
                b'&' => {
                    if let Some(r) = self.get(0) {
                        append(ReplacementPiece::Capture(r))?;
                    }
                    i += 2;
                }
                d @ b'0'..=b'9' => {
                    let group = (d - b'0') as usize;
                    if let Some(r) = self.get(group) {
                        append(ReplacementPiece::Capture(r))?;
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
                        {
                            append(ReplacementPiece::Capture(r))?;
                        }
                        i = j + 1;
                    } else {
                        append(ReplacementPiece::Text("$"))?;
                        i += 1;
                    }
                }
                _ => {
                    append(ReplacementPiece::Text("$"))?;
                    i += 1;
                }
            }
        }
        Some(())
    }
}

enum ReplacementPiece<'a> {
    Text(&'a str),
    Capture(Range<usize>),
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

    fn matches(&self, ch: char, case_sensitive: bool, comparisons: &mut usize) -> bool {
        let shorthand = self.shorthands.iter().any(|s| {
            *comparisons += 1;
            s.matches(ch)
        });
        let mut contains = |c: char| {
            self.ranges
                .binary_search_by(|&(lo, hi)| {
                    *comparisons += 1;
                    c.clamp(lo, hi).cmp(&c)
                })
                .is_ok()
        };
        let hit = shorthand
            || contains(ch)
            || (!case_sensitive && {
                let key = case_key(ch);
                let upper = single_case(key, key.to_uppercase());
                (key != ch && contains(key)) || (upper != ch && upper != key && contains(upper))
            });
        hit != self.negated
    }

    fn can_match_newline(&self) -> bool {
        self.matches('\n', true, &mut 0) || self.matches('\r', true, &mut 0)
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

impl Ast {
    fn nullable(&self) -> bool {
        match self {
            Self::Empty | Self::Assert(_) => true,
            Self::Concat(items) => items.iter().all(Self::nullable),
            Self::Alt(items) => items.iter().any(Self::nullable),
            Self::Repeat { inner, min, .. } => *min == 0 || inner.nullable(),
            Self::Group { inner, .. } => inner.nullable(),
            Self::Char(_) | Self::Any | Self::Class(_) | Self::Shorthand(_) => false,
        }
    }
}

/// Reusable scratch buffers for [`LinearRegex`] matching (`0 B` steady-state allocations across
/// lines once warmed).
#[derive(Debug, Default, Clone)]
pub struct RegexScratch {
    curr: Vec<Thread>,
    next: Vec<Thread>,
    visited: Vec<u32>,
    generation: u32,
    dfs_stack: Vec<Thread>,
    dead_bits: Vec<u64>,
    range: Range<usize>,
    seed_limit: usize,
    pos: usize,
    remaining: usize,
    best: Option<[usize; MAX_CAPTURE_SLOTS]>,
    outcome: ScanOutcome,
    dead_base: usize,
    dead_through: usize,
    trial_entries: Vec<u32>,
    last_steps: usize,
    slice: StepBudget,
    high_water: usize,
    scalar_credit: usize,
    commit_index: Option<usize>,
    skip_empty: bool,
    // While suspended inside an epsilon closure, curr, next, visited and dfs_stack
    // are live. Resume the same seed without charging the input scalar twice.
    paused_seed: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
struct Thread {
    pc: usize,
    slots: [usize; MAX_CAPTURE_SLOTS],
}

impl RegexScratch {
    pub(crate) fn high_water(&self) -> usize {
        self.high_water
    }
    pub(crate) fn set_slice(&mut self, budget: StepBudget) {
        self.slice = budget;
    }
    pub(crate) fn remaining_slice(&self) -> StepBudget {
        self.slice
    }
    // One dispatch is one cooperative step. The independent global safety
    // budget additionally charges payload bytes, memo lookups and comparisons.
    fn dispatch(&mut self) -> bool {
        if self.slice.max_steps == 0 {
            return false;
        }
        self.slice.max_steps -= 1;
        true
    }
    fn admit_scalar(&mut self, ch: Option<char>) -> bool {
        let width = ch.map_or(0, char::len_utf8);
        let take = (width - self.scalar_credit).min(self.slice.max_bytes);
        self.scalar_credit += take;
        self.slice.max_bytes -= take;
        self.high_water = self.high_water.max(self.pos + self.scalar_credit);
        if self.scalar_credit < width {
            return false;
        }
        self.scalar_credit = 0;
        true
    }
    /// Creates an empty scratch workspace that grows once and is reused across calls.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Pre-warms scratch vector capacities for steady-state `0 B` regex searches.
    pub fn prewarm(&mut self, max_states: usize) {
        let max_states = max_states.saturating_add(1);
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

    /// Reserves read-ahead and failure memoization space for a scan of `bytes` bytes.
    pub fn prewarm_for_bytes(&mut self, states: usize, bytes: usize) {
        self.prewarm(states);
        let cells = bytes.saturating_add(1).saturating_mul(states);
        self.trial_entries.reserve(
            cells
                .min(MAX_TRIAL_ENTRIES)
                .saturating_sub(self.trial_entries.len()),
        );
        self.dead_bits.reserve(
            cells
                .min(MAX_DEAD_BITS)
                .div_ceil(64)
                .saturating_sub(self.dead_bits.len()),
        );
    }

    /// Work charged for bytes, epsilon closure, transitions and memoization in the last scan.
    #[inline]
    #[must_use]
    pub const fn last_step_count(&self) -> usize {
        self.last_steps
    }

    // Only a fallback to an earlier winner can revisit dead states. Once a winner
    // passes the furthest such position, reuse the storage for a fresh interval.
    fn reset_memo(&mut self) {
        self.dead_bits.clear();
        self.dead_base = self.pos;
        self.dead_through = self.pos;
    }

    fn memoized_failure(&mut self, pc: usize, columns: usize) -> Result<bool, ()> {
        if self.best.is_none() && self.pos > self.dead_through {
            return Ok(false);
        }
        let bit = (self.pos - self.dead_base)
            .saturating_mul(columns)
            .saturating_add(pc);
        if self
            .dead_bits
            .get(bit >> 6)
            .is_some_and(|word| word & (1 << (bit & 63)) != 0)
        {
            return Ok(true);
        }
        if self.best.is_some() {
            // Only paths above an existing winner can become memoized failures.
            self.charge(1)?;
            if bit >= MAX_DEAD_BITS || self.trial_entries.len() >= MAX_TRIAL_ENTRIES {
                return Err(());
            }
            self.trial_entries.push(bit as u32);
        }
        Ok(false)
    }

    /// Completion status of the most recent scan using this scratch space.
    #[must_use]
    pub const fn last_scan_outcome(&self) -> ScanOutcome {
        self.outcome
    }

    #[inline]
    fn charge(&mut self, amount: usize) -> Result<(), ()> {
        self.remaining = self.remaining.checked_sub(amount).ok_or(())?;
        self.last_steps += amount;
        Ok(())
    }

    fn commit_trial_dead(&mut self) -> Result<bool, ()> {
        let mut index = self.commit_index.unwrap_or(0);
        while let Some(&bit) = self.trial_entries.get(index) {
            if !self.dispatch() {
                self.commit_index = Some(index);
                return Ok(false);
            }
            self.charge(1)?;
            let word = bit as usize >> 6;
            if word >= self.dead_bits.len() {
                self.dead_bits.push(0);
                continue;
            }
            self.dead_bits[word] |= 1u64 << (bit & 63);
            index += 1;
        }
        self.commit_index = None;
        if index != 0 {
            self.dead_through = self.dead_through.max(self.pos);
            self.trial_entries.clear();
        }
        Ok(true)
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
        let mut options = options;
        let mut parser = Parser::new(pattern);
        if pattern.starts_with("(?i)") {
            options.case_sensitive = false;
            parser.pos = "(?i)".len();
        }
        parser.case_sensitive = options.case_sensitive;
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
    /// Returns `None` on invalid input or budget exhaustion. Use [`Self::find_at_with_scratch`]
    /// to inspect the outcome when the distinction matters.
    #[must_use]
    pub fn find_at(&self, text: &str, start_byte: usize) -> Option<RegexCaptures> {
        let mut scratch = RegexScratch::new();
        self.find_at_with_scratch(text, start_byte, &mut scratch)
    }

    /// Finds the leftmost-first match starting at or after `start_byte` reusing `scratch`.
    /// Inspect [`RegexScratch::last_scan_outcome`] to distinguish exhaustion from no match.
    #[must_use]
    pub fn find_at_with_scratch(
        &self,
        text: &str,
        start_byte: usize,
        scratch: &mut RegexScratch,
    ) -> Option<RegexCaptures> {
        let mut found = None;
        if !text.is_char_boundary(start_byte) {
            scratch.last_steps = 0;
            scratch.outcome = ScanOutcome::Cancelled;
            return None;
        }
        self.begin(scratch, start_byte..text.len(), DEFAULT_MAX_STEPS);
        self.resume(Input::Text(text), scratch, None, |caps| {
            found = Some(caps);
            false
        });
        found
    }

    /// Visits non-overlapping matches in `text`. A visitor returning `false` stops the scan.
    pub fn find_all_with_scratch(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
        visit: impl FnMut(RegexCaptures) -> bool,
    ) -> ScanOutcome {
        self.find_all_bounded_with_scratch(text, scratch, DEFAULT_MAX_STEPS, visit)
    }

    /// Like [`Self::find_all_with_scratch`] with a global work budget across all matches.
    pub fn find_all_bounded_with_scratch(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
        step_budget: usize,
        visit: impl FnMut(RegexCaptures) -> bool,
    ) -> ScanOutcome {
        self.begin(scratch, 0..text.len(), step_budget);
        self.resume(Input::Text(text), scratch, None, visit)
    }

    /// Streams a bounded byte range with absolute capture offsets and document assertion context.
    /// Invalid range boundaries cancel the scan. Only finalized matches reach the visitor.
    pub fn scan_rope(
        &self,
        rope: &Rope,
        range: Range<usize>,
        scratch: &mut RegexScratch,
        step_budget: usize,
        visit: impl FnMut(RegexCaptures) -> bool,
    ) -> ScanOutcome {
        if range.start > range.end
            || range.end > rope.len_bytes()
            || !rope.is_valid_cursor_boundary(range.start)
            || !rope.is_valid_cursor_boundary(range.end)
        {
            scratch.last_steps = 0;
            scratch.outcome = ScanOutcome::Cancelled;
            return scratch.outcome;
        }
        self.begin(scratch, range, step_budget);
        self.resume(Input::Rope(rope), scratch, None, visit)
    }

    /// Convenience helper returning finalized matches within the default work budget.
    /// Use [`Self::find_all_with_scratch`] for an explicit completeness check before edits.
    #[must_use]
    pub fn find_all(&self, text: &str) -> Vec<RegexCaptures> {
        let mut out = Vec::new();
        self.find_all_with_scratch(text, &mut RegexScratch::new(), |caps| {
            out.push(caps);
            true
        });
        out
    }

    pub(crate) fn begin(&self, s: &mut RegexScratch, range: Range<usize>, budget: usize) {
        s.curr.clear();
        s.next.clear();
        s.trial_entries.clear();
        s.best = None;
        s.pos = range.start;
        s.high_water = s.pos;
        s.last_steps = 0;
        s.slice = StepBudget::UNLIMITED;
        s.scalar_credit = 0;
        s.commit_index = None;
        s.skip_empty = false;
        s.paused_seed = None;
        s.remaining = budget;
        s.visited.resize(self.program.len(), 0);
        s.reset_memo();
        s.seed_limit = usize::MAX;
        s.range = range;
        s.outcome = ScanOutcome::Stopped;
    }

    // Resolve matches crossing either edge from the document's actual frontier.
    // Beyond the window only pending paths may consume the remaining step budget.
    pub(crate) fn scan_window(
        &self,
        rope: &Rope,
        window: Range<usize>,
        include_eof: bool,
        scratch: &mut RegexScratch,
        budget: usize,
        mut visit: impl FnMut(RegexCaptures) -> bool,
    ) -> ScanOutcome {
        if !self.can_match_newline {
            return self.scan_rope(rope, window, scratch, budget, visit);
        }
        self.begin(scratch, 0..rope.len_bytes(), budget);
        if !include_eof {
            scratch.seed_limit = window.end;
        }
        self.resume_rope(rope, scratch, None, |caps| {
            let m = caps.full_match();
            (m.start < window.start && m.end <= window.start) || visit(caps)
        })
    }

    pub(crate) fn resume_rope(
        &self,
        rope: &Rope,
        s: &mut RegexScratch,
        pause_at: Option<usize>,
        visit: impl FnMut(RegexCaptures) -> bool,
    ) -> ScanOutcome {
        self.resume(Input::Rope(rope), s, pause_at, visit)
    }

    fn resume(
        &self,
        input: Input<'_>,
        s: &mut RegexScratch,
        pause_at: Option<usize>,
        mut visit: impl FnMut(RegexCaptures) -> bool,
    ) -> ScanOutcome {
        s.outcome = self
            .run(input, s, pause_at, &mut visit)
            .unwrap_or(ScanOutcome::BudgetExceeded);
        s.outcome
    }

    // Seeds are deferred until the next scalar is available. A line-budget pause therefore
    // preserves the complete frontier, including priority, captures and tentative acceptance.
    fn run(
        &self,
        input: Input<'_>,
        s: &mut RegexScratch,
        pause_at: Option<usize>,
        visit: &mut impl FnMut(RegexCaptures) -> bool,
    ) -> Result<ScanOutcome, ()> {
        'restart: loop {
            let mut prev = input.before(s.pos);
            let mut chars = input.chars(s.pos..s.range.end).peekable();
            loop {
                if s.pos >= s.seed_limit && s.curr.is_empty() && s.best.is_none() {
                    return Ok(ScanOutcome::Complete);
                }
                if pause_at.is_some_and(|limit| s.pos >= limit)
                    || s.slice.max_lines == 0
                    || s.slice.max_steps == 0
                {
                    return Ok(ScanOutcome::Stopped);
                }
                let consume = chars.peek().copied();
                if s.commit_index.is_none() {
                    if s.paused_seed.is_none() && !s.admit_scalar(consume) {
                        return Ok(ScanOutcome::Stopped);
                    }
                    if s.skip_empty {
                        s.skip_empty = false;
                        s.dispatch();
                        s.charge(1)?;
                    } else {
                        let next = consume.or_else(|| input.at(s.range.end));
                        if !self.step(s, prev, next, consume)? {
                            return Ok(ScanOutcome::Stopped);
                        }
                    }
                }
                if s.curr.is_empty() && s.best.is_some() {
                    if !s.commit_trial_dead()? {
                        return Ok(ScanOutcome::Stopped);
                    }
                    let caps = RegexCaptures {
                        slots: s.best.take().unwrap(),
                        group_count: self.group_count,
                    };
                    let matched = caps.full_match();
                    if !visit(caps) {
                        return Ok(ScanOutcome::Stopped);
                    }
                    if matched.end < s.pos {
                        s.pos = matched.end;
                        s.skip_empty = matched.is_empty();
                        continue 'restart;
                    }
                    if !matched.is_empty() {
                        continue;
                    }
                }
                let Some(ch) = chars.next() else {
                    return Ok(ScanOutcome::Complete);
                };
                s.pos += ch.len_utf8();
                if ch == '\n' || ch == '\r' && chars.peek() != Some(&'\n') {
                    s.slice.max_lines -= 1;
                }
                prev = Some(ch);
            }
        }
    }

    fn step(
        &self,
        s: &mut RegexScratch,
        prev: Option<char>,
        next: Option<char>,
        consume: Option<char>,
    ) -> Result<bool, ()> {
        let interior = prev == Some('\r') && next == Some('\n');
        let resume = s.paused_seed.take();
        if resume.is_none() {
            s.dispatch();
            s.charge(consume.map_or(1, char::len_utf8))?;
            bump_gen(&mut s.generation, &mut s.visited);
            if s.best.is_none() && !interior && s.pos < s.seed_limit {
                s.curr.push(Thread {
                    pc: 0,
                    slots: [UNSET_SLOT; MAX_CAPTURE_SLOTS],
                });
            }
            s.next.clear();
        }
        let stamp = s.generation;
        'seeds: for i in resume.unwrap_or(0)..s.curr.len() {
            if resume != Some(i) {
                s.dfs_stack.clear();
                s.dfs_stack.push(s.curr[i]);
            }
            while !s.dfs_stack.is_empty() {
                if !s.dispatch() {
                    s.paused_seed = Some(i);
                    return Ok(false);
                }
                let Thread { pc, mut slots } = s.dfs_stack.pop().unwrap();
                s.charge(1)?;
                if s.visited[pc] == stamp {
                    continue;
                }
                s.visited[pc] = stamp;
                if s.memoized_failure(pc, self.program.len())? {
                    continue;
                }
                match self.program[pc] {
                    Inst::Jump(target) => s.dfs_stack.push(Thread { pc: target, slots }),
                    Inst::Split { primary, secondary } => {
                        s.dfs_stack.push(Thread {
                            pc: secondary,
                            slots,
                        });
                        s.dfs_stack.push(Thread { pc: primary, slots });
                    }
                    Inst::Save(slot) => {
                        slots[slot] = s.pos;
                        s.dfs_stack.push(Thread { pc: pc + 1, slots });
                    }
                    Inst::Assert(kind) => {
                        if eval_assert(kind, prev, next) {
                            s.dfs_stack.push(Thread { pc: pc + 1, slots });
                        }
                    }
                    Inst::Match => {
                        if !interior {
                            s.best = Some(slots);
                            s.trial_entries.clear();
                            if s.pos > s.dead_through {
                                s.reset_memo();
                            }
                            // Only the already-enqueued, higher priority continuations survive.
                            break 'seeds;
                        }
                    }
                    inst => {
                        s.charge(1)?;
                        let mut comparisons = 0;
                        let matched = consume.is_some_and(|c| match inst {
                            Inst::Char { ch, case_sensitive } => {
                                char_matches(c, ch, case_sensitive)
                            }
                            Inst::Any => !matches!(c, '\r' | '\n'),
                            Inst::Shorthand(sh) => sh.matches(c),
                            Inst::Class { id, case_sensitive } => {
                                self.classes[id].matches(c, case_sensitive, &mut comparisons)
                            }
                            _ => unreachable!(),
                        });
                        s.charge(comparisons)?;
                        if matched {
                            s.next.push(Thread { pc: pc + 1, slots });
                        }
                    }
                }
            }
        }
        std::mem::swap(&mut s.curr, &mut s.next);
        Ok(true)
    }
}

#[derive(Clone, Copy)]
enum Input<'a> {
    Text(&'a str),
    Rope(&'a Rope),
}

impl<'a> Input<'a> {
    fn chars(self, range: Range<usize>) -> impl Iterator<Item = char> + 'a {
        let (text, chunks) = match self {
            Self::Text(text) => (&text[range], None),
            Self::Rope(rope) => (
                "",
                Some(rope.chunks_in(range).expect("validated scan boundaries")),
            ),
        };
        text.chars()
            .chain(chunks.into_iter().flatten().flat_map(str::chars))
    }
    fn before(self, pos: usize) -> Option<char> {
        match self {
            Self::Text(text) => text[..pos].chars().next_back(),
            Self::Rope(rope) => rope.char_before(pos),
        }
    }
    fn at(self, pos: usize) -> Option<char> {
        match self {
            Self::Text(text) => text[pos..].chars().next(),
            Self::Rope(rope) => rope.char_at(pos),
        }
    }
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

// Fold only one-to-one scalar mappings. Round-trip through uppercase to
// unify non-bijective pairs such as final sigma and ordinary sigma. If an
// expansion requires several scalars, keep the original scalar at that stage.
fn single_case(ch: char, mut mapped: impl Iterator<Item = char>) -> char {
    match (mapped.next(), mapped.next()) {
        (Some(c), None) => c,
        _ => ch,
    }
}
fn case_key(ch: char) -> char {
    if ch.is_ascii() {
        return ch.to_ascii_lowercase();
    }
    let upper = single_case(ch, ch.to_uppercase());
    single_case(upper, upper.to_lowercase())
}
#[inline]
fn char_matches(a: char, b: char, case_sensitive: bool) -> bool {
    a == b || (!case_sensitive && case_key(a) == case_key(b))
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
    case_sensitive: bool,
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
            case_sensitive: true,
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
        // Canonicalize singleton keys before merging adjacent ranges. This
        // keeps class membership logarithmic even for thousands of scalars.
        if !self.case_sensitive {
            for (lo, hi) in &mut ranges {
                if lo == hi {
                    *lo = case_key(*lo);
                    *hi = *lo;
                }
            }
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
                let mut last_body = self.program.len();
                for _ in 0..*min {
                    last_body = self.program.len();
                    self.compile_ast(inner)?;
                }
                match max {
                    Some(max_n) => {
                        // Each bounded copy already has its own entry split.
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
                    None if *min > 0 => {
                        // The final mandatory copy falls through to a fresh split.
                        // If it matched empty, its entry was already visited at
                        // this byte, so the exit beats lower-priority alternatives.
                        let exit = self.program.len() + 1;
                        let (primary, secondary) = if *greedy {
                            (last_body, exit)
                        } else {
                            (exit, last_body)
                        };
                        self.emit(Inst::Split { primary, secondary })?;
                    }
                    None => {
                        let split_pc = self.emit(Inst::Split {
                            primary: 0,
                            secondary: 0,
                        })?;
                        let body_pc = self.program.len();
                        self.compile_ast(inner)?;
                        // A nullable body's first empty path must reach an unvisited
                        // exit before lower-priority consuming alternatives. Compile
                        // x* as (x+)? with distinct entry and loop decisions.
                        let nullable_star = *min == 0 && inner.nullable();
                        let back = self.emit(Inst::Jump(split_pc))?;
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
                        if nullable_star {
                            self.program[back] = self.program[split_pc];
                        }
                    }
                }
                Ok(())
            }
        }
    }
}
