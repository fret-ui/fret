//! Streaming literal and ReDoS-proof linear NFA regex search with original byte coordinates.
//!
//! Neither [`SearchOptions`] nor [`SearchSession`] ever flattens a backing [`Rope`] into a
//! contiguous `String`; both literal KMP scanning and linear-time Thompson NFA regex matching
//! stream bounded chunks or individual logical lines, with cached tables and reusable scratch
//! buffers so steady-state scrolling with an active search incurs `0 B` heap allocations.

use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    ChangeError, ChangeSet, EditorDocument, HistoryGroupKind, MultiCursorEdit, Rope,
    SelectionRange, SelectionSet, TextEdit,
    regex_nfa::{
        DEFAULT_MAX_STEPS, LinearRegex, RegexError, RegexOptions, RegexScratch, ScanOutcome,
    },
    rope::build_kmp_table,
    selection::{is_word_char, snap_grapheme_floor_rope},
};

/// Default maximum number of document-wide matches indexed for overview rulers and counts.
pub const DEFAULT_MAX_INDEXED_MATCHES: usize = 100_000;
/// Default upper bound on matches projected into a single visible viewport window.
pub const DEFAULT_MAX_WINDOW_MATCHES: usize = 4_096;

/// Maximum edits in a default atomic replacement plan.
pub const DEFAULT_MAX_REPLACE_MATCHES: usize = 100_000;
/// Maximum cumulative inserted UTF-8 bytes in a default replacement plan (16 MiB).
pub const DEFAULT_MAX_REPLACE_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

/// Literal or regex search policy. Case-insensitive matching uses Unicode lowercase folding.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SearchOptions {
    /// Compare original scalars.
    pub case_sensitive: bool,
    /// Exclude matches touching another Unicode word character.
    pub whole_word: bool,
}

/// Half-open byte interval in the original rope.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SearchMatch {
    /// Inclusive start.
    pub start: usize,
    /// Exclusive end.
    pub end: usize,
}

impl SearchMatch {
    /// Creates a half-open match in byte coordinates.
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// Returns the half-open byte range `self.start..self.end`.
    #[inline]
    #[must_use]
    pub const fn range(self) -> Range<usize> {
        self.start..self.end
    }

    /// Replaces this match and puts a caret after the replacement.
    pub fn build_replace(self, rope: &Rope, text: &str) -> Result<MultiCursorEdit, ChangeError> {
        if self.start > self.end {
            return Err(ChangeError::InvalidRange {
                from: self.start,
                to: self.end,
            });
        }
        for offset in [self.start, self.end] {
            if offset > rope.len_bytes() {
                return Err(ChangeError::OutOfBounds {
                    offset,
                    doc_len: rope.len_bytes(),
                });
            }
            if !rope.is_valid_cursor_boundary(offset) {
                return Err(if rope.is_char_boundary(offset) {
                    ChangeError::SplitCrLf { offset }
                } else {
                    ChangeError::InvalidUtf8Boundary { offset }
                });
            }
        }
        // Regex ranges are scalar-aligned and may cover part of a grapheme.
        // Snap only the resulting caret, never the matched replacement interval.
        let edit = TextEdit::replace(self.start, self.end, text);
        let changes = ChangeSet::from_edits(rope.len_bytes(), [edit])?;
        let selection = crate::selection::finalize_post_edit_carets(
            rope,
            &changes,
            &[self.start + text.len()],
            0,
        )?;
        Ok(MultiCursorEdit { changes, selection })
    }
}

#[derive(Debug, Clone, Default)]
struct LiteralCursor {
    index: usize,
    matched: usize,
    before: Option<char>,
}
impl LiteralCursor {
    // Both window scans and cooperative slices feed the same KMP transition.
    fn feed(
        &mut self,
        byte: u8,
        start: Option<usize>,
        pat: &[u8],
        table: &[usize],
        ring: &mut [Option<usize>],
    ) -> Option<usize> {
        ring[self.index] = start;
        self.index = (self.index + 1) % pat.len();
        while self.matched > 0 && pat[self.matched] != byte {
            self.matched = table[self.matched - 1];
        }
        if pat[self.matched] == byte {
            self.matched += 1;
        }
        if self.matched == pat.len() {
            self.matched = table[self.matched - 1];
            ring[self.index]
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Default)]
struct LiteralScratch {
    starts: Vec<Option<usize>>,
    scratch: String,
    lower: String,
    continuation: Option<LiteralCursor>,
}

impl LiteralScratch {
    fn prewarm(&mut self, pat_len: usize, buf_bytes: usize) {
        if self.starts.capacity() < pat_len {
            self.starts.reserve(pat_len - self.starts.len());
        }
        if self.scratch.capacity() < buf_bytes {
            self.scratch.reserve(buf_bytes - self.scratch.len());
        }
        if self.lower.capacity() < 64 {
            self.lower.reserve(64 - self.lower.len());
        }
    }
}

fn scan_literal_precompiled(
    options: SearchOptions,
    rope: &Rope,
    pat: &[u8],
    table: &[usize],
    range: Range<usize>,
    state: &mut LiteralScratch,
    mut visit: impl FnMut(SearchMatch) -> bool,
) -> ScanOutcome {
    if pat.is_empty() || range.is_empty() || range.start >= rope.len_bytes() {
        return ScanOutcome::Complete;
    }
    // A logical line start is already a grapheme break, even across rope leaves.
    let floor = |at| match rope.char_before(at) {
        Some('\n') => at,
        Some('\r') if rope.char_at(at) != Some('\n') => at,
        _ => snap_grapheme_floor_rope(rope, at),
    };
    let start = floor(range.start);
    let end = floor(range.end.min(rope.len_bytes()));
    if end <= start {
        return ScanOutcome::Complete;
    }
    let resume = state.continuation.take();
    if resume.is_none() {
        state.starts.clear();
    }
    state.starts.resize(pat.len(), None);
    state.scratch.clear();
    state.lower.clear();

    let mut pos = start;
    let mut cursor = resume.unwrap_or_else(|| LiteralCursor {
        before: if options.whole_word && start > 0 {
            rope.char_before(start)
        } else {
            None
        },
        ..Default::default()
    });
    let Ok(mut chunks) = rope.chunks_in(start..end) else {
        return ScanOutcome::Cancelled;
    };
    while let Some(chunk) = chunks.next() {
        state.scratch.push_str(chunk);
        let mut used = 0;
        while let Some(cluster) = state.scratch[used..].graphemes(true).next() {
            if used + cluster.len() == state.scratch.len() && pos + cluster.len() < end {
                let target = cluster.len().saturating_mul(2);
                state.scratch.drain(..used);
                used = 0;
                for extra in chunks.by_ref() {
                    state.scratch.push_str(extra);
                    if state.scratch.len() >= target {
                        break;
                    }
                }
                continue;
            }
            let bytes = if options.case_sensitive {
                cluster.as_bytes()
            } else {
                state.lower.clear();
                state
                    .lower
                    .extend(cluster.chars().flat_map(char::to_lowercase));
                state.lower.as_bytes()
            };
            for (i, &byte) in bytes.iter().enumerate() {
                let start = (i == 0
                    && pos >= range.start
                    && !(options.whole_word && cursor.before.is_some_and(is_word_char)))
                .then_some(pos);
                if let Some(from) = cursor.feed(byte, start, pat, table, &mut state.starts)
                    && i + 1 == bytes.len()
                {
                    let to = pos + cluster.len();
                    let after = || {
                        state.scratch[used + cluster.len()..]
                            .chars()
                            .next()
                            .or_else(|| rope.char_at(to))
                    };
                    if !(options.whole_word && after().is_some_and(is_word_char))
                        && !visit(SearchMatch {
                            start: from,
                            end: to,
                        })
                    {
                        return ScanOutcome::Stopped;
                    }
                }
            }
            cursor.before = cluster.chars().next_back();
            used += cluster.len();
            pos += cluster.len();
        }
        state.scratch.clear();
    }
    if end < rope.len_bytes() {
        state.continuation = Some(cursor);
    }
    ScanOutcome::Complete
}

impl SearchOptions {
    /// Creates a search policy.
    pub const fn new(case_sensitive: bool, whole_word: bool) -> Self {
        Self {
            case_sensitive,
            whole_word,
        }
    }

    fn scan(
        self,
        rope: &Rope,
        needle: &str,
        range: Range<usize>,
        visit: impl FnMut(SearchMatch) -> bool,
    ) {
        if needle.is_empty() || range.is_empty() || range.start >= rope.len_bytes() {
            return;
        }
        let folded = if self.case_sensitive {
            needle.to_owned()
        } else {
            needle.chars().flat_map(char::to_lowercase).collect()
        };
        let pat = folded.as_bytes();
        let table = build_kmp_table(pat);
        let mut scratch = LiteralScratch::default();
        scan_literal_precompiled(self, rope, pat, &table, range, &mut scratch, visit);
    }

    /// Non-overlapping matches entirely contained in the given byte window.
    pub fn find_all_in_range(
        self,
        rope: &Rope,
        needle: &str,
        range: Range<usize>,
    ) -> Vec<SearchMatch> {
        let mut result = Vec::new();
        self.scan(rope, needle, range, |m| {
            if result
                .last()
                .is_none_or(|prev: &SearchMatch| prev.end <= m.start)
            {
                result.push(m);
            }
            true
        });
        result
    }

    /// First match starting at or after the cursor, wrapping once.
    pub fn find_next(self, rope: &Rope, needle: &str, from: usize) -> Option<SearchMatch> {
        let mut found = None;
        let mut take = |m| {
            found = Some(m);
            false
        };
        self.scan(rope, needle, from..rope.len_bytes(), &mut take);
        if found.is_none() && from > 0 {
            self.scan(rope, needle, 0..rope.len_bytes(), |m| {
                found = Some(m);
                false
            });
        }
        found
    }

    /// Last match ending at or before the cursor, wrapping once.
    pub fn find_prev(self, rope: &Rope, needle: &str, from: usize) -> Option<SearchMatch> {
        let mut found = None;
        self.scan(rope, needle, 0..from, |m| {
            found = Some(m);
            true
        });
        if found.is_none() && from < rope.len_bytes() {
            self.scan(rope, needle, 0..rope.len_bytes(), |m| {
                found = Some(m);
                true
            });
        }
        found
    }

    /// Builds a single transaction with one resulting caret per replacement.
    pub fn build_replace_all(
        self,
        rope: &Rope,
        needle: &str,
        text: &str,
    ) -> Result<Option<MultiCursorEdit>, ChangeError> {
        let matches = self.find_all_in_range(rope, needle, 0..rope.len_bytes());
        if matches.is_empty() {
            return Ok(None);
        }
        let ranges = matches
            .into_iter()
            .map(|m| SelectionRange::new(m.start, m.end));
        SelectionSet::from_ranges(ranges, 0, rope)
            .build_insert_text(rope, text)
            .map(Some)
    }
}

impl EditorDocument {
    /// Replaces the session's matches in one isolated standalone transaction.
    pub fn replace_all(
        &mut self,
        session: &mut SearchSession,
        replacement: &str,
        time_ms: u64,
    ) -> Result<usize, ReplaceError> {
        session.replace_all(self, replacement, time_ms)
    }
    /// Applies a prepared edit as one isolated history entry, returning its inverse.
    pub fn apply_edit(
        &mut self,
        edit: MultiCursorEdit,
        time_ms: u64,
    ) -> Result<ChangeSet, ChangeError> {
        let (changes, selection) = edit.into_parts();
        self.apply_change_set(&changes, selection, time_ms, HistoryGroupKind::Isolated)
    }
}

// ============================================================================
// SearchQuery & SearchSession (Literal + ReDoS-proof Linear NFA Regex)
// ============================================================================

/// Declarative query driving [`SearchSession`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SearchQuery {
    /// Streaming literal substring search.
    Literal {
        /// Literal text to search for.
        needle: String,
        /// Case sensitivity and whole-word options.
        options: SearchOptions,
    },
    /// ReDoS-proof linear-time Thompson NFA regular expression search.
    Regex {
        /// Regular expression pattern.
        pattern: String,
        /// Case sensitivity and whole-word options.
        options: SearchOptions,
    },
}

impl SearchQuery {
    /// Creates a literal search query.
    #[must_use]
    pub fn literal(needle: impl Into<String>, options: SearchOptions) -> Self {
        Self::Literal {
            needle: needle.into(),
            options,
        }
    }

    /// Creates a linear-time NFA regex search query.
    #[must_use]
    pub fn regex(pattern: impl Into<String>, options: SearchOptions) -> Self {
        Self::Regex {
            pattern: pattern.into(),
            options,
        }
    }

    /// Returns whether the raw query string is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Literal { needle, .. } => needle.is_empty(),
            Self::Regex { pattern, .. } => pattern.is_empty(),
        }
    }
}

/// Failure to build or apply an atomic document replacement.
#[derive(Debug)]
#[non_exhaustive]
pub enum ReplaceError {
    /// Enumeration did not finish against the originating snapshot.
    Incomplete(ScanOutcome),
    /// The plan exceeded its edit count, expanded byte limit, or allocation capacity.
    OutputBudgetExceeded,
    /// The edit failed validation or application.
    Change(ChangeError),
    /// Store rejected the prepared edit.
    Transaction(crate::TransactionError),
}

impl From<ChangeError> for ReplaceError {
    fn from(error: ChangeError) -> Self {
        Self::Change(error)
    }
}

impl std::fmt::Display for ReplaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Incomplete(reason) => write!(f, "search incomplete ({reason:?})"),
            Self::OutputBudgetExceeded => f.write_str("replacement output budget exceeded"),
            Self::Change(error) => error.fmt(f),
            Self::Transaction(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ReplaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Change(error) => Some(error),
            Self::Transaction(error) => Some(error),
            Self::Incomplete(_) | Self::OutputBudgetExceeded => None,
        }
    }
}

impl From<Range<usize>> for SearchMatch {
    fn from(r: Range<usize>) -> Self {
        Self::new(r.start, r.end)
    }
}

#[derive(Debug, Clone)]
struct ScanKey {
    rope: Rope,
    revision: u64,
    query_gen: u64,
    cap: usize,
}

impl ScanKey {
    fn new(rope: &Rope, revision: u64, query_gen: u64, cap: usize) -> Self {
        Self {
            rope: rope.clone(),
            revision,
            query_gen,
            cap,
        }
    }
    fn matches(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.query_gen == other.query_gen
            && self.cap == other.cap
            && self.rope.ptr_eq(&other.rope)
    }
}

fn push_match(out: &mut Vec<SearchMatch>, cap: usize, m: SearchMatch) -> bool {
    if out
        .last()
        .is_some_and(|prev| prev.end > m.start || *prev == m)
    {
        return true;
    }
    if out.len() >= cap {
        return false;
    }
    out.push(m);
    true
}

/// Stateful, incremental, bounded-window find & replace session supporting both literal search
/// and ReDoS-proof linear NFA regex search with capture-group replacement (`$0`, `$1`..`$9`, `$$`).
///
/// Active matches are bound to the exact [`Rope`] snapshot they were resolved against so stale
/// edits never corrupt text during [`Self::replace_active`]. Precompiled KMP tables and scratch
/// buffers keep steady-state window synchronization at `0 B` heap allocations once warmed.
#[derive(Debug, Clone)]
pub struct SearchSession {
    query: Option<SearchQuery>,
    compiled_regex: Option<LinearRegex>,
    regex_error: Option<RegexError>,
    literal_folded: String,
    literal_kmp: Vec<usize>,
    literal_scratch: LiteralScratch,

    window_ranges: Vec<Range<usize>>,
    query_gen: u64,
    step_budget: usize,
    last_outcome: ScanOutcome,
    window_key: Option<ScanKey>,
    window_outcome: ScanOutcome,
    window_matches: Vec<SearchMatch>,
    window_truncated: bool,

    active_match: Option<SearchMatch>,
    active_rope: Option<Rope>,

    indexed_matches: Vec<SearchMatch>,
    max_indexed_matches: usize,
    scan_cursor_line: usize,
    index_key: Option<ScanKey>,
    index_outcome: ScanOutcome,
    index_regex: RegexScratch,
    index_literal: LiteralScratch,
    scan_complete: bool,
    scan_truncated: bool,

    regex_scratch: RegexScratch,
    replace_scratch: String,
    max_replace_matches: usize,
    max_replace_output_bytes: usize,
}

impl Default for SearchSession {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchSession {
    /// Creates an inactive search session with default match-index budget.
    #[must_use]
    pub fn new() -> Self {
        Self {
            query: None,
            compiled_regex: None,
            regex_error: None,
            literal_folded: String::new(),
            literal_kmp: Vec::new(),
            literal_scratch: LiteralScratch::default(),
            window_ranges: Vec::new(),
            query_gen: 0,
            step_budget: DEFAULT_MAX_STEPS,
            last_outcome: ScanOutcome::Complete,
            window_key: None,
            window_outcome: ScanOutcome::Complete,
            window_matches: Vec::new(),
            window_truncated: false,
            active_match: None,
            active_rope: None,
            indexed_matches: Vec::new(),
            max_indexed_matches: DEFAULT_MAX_INDEXED_MATCHES,
            scan_cursor_line: 0,
            index_key: None,
            index_outcome: ScanOutcome::Complete,
            index_regex: RegexScratch::new(),
            index_literal: LiteralScratch::default(),
            scan_complete: true,
            scan_truncated: false,
            regex_scratch: RegexScratch::new(),
            replace_scratch: String::new(),
            max_replace_matches: DEFAULT_MAX_REPLACE_MATCHES,
            max_replace_output_bytes: DEFAULT_MAX_REPLACE_OUTPUT_BYTES,
        }
    }

    /// Pre-warms scratch, KMP, regex, and window match capacities so steady-state frame sync
    /// allocates `0 B` even while a search query is active.
    pub fn prewarm(&mut self, line_bytes: usize, window_matches: usize) {
        if self.window_matches.capacity() < window_matches {
            self.window_matches
                .reserve(window_matches - self.window_matches.len());
        }
        if self.window_ranges.capacity() < 16 {
            self.window_ranges.reserve(16 - self.window_ranges.len());
        }
        self.literal_scratch
            .prewarm(self.literal_kmp.len().max(64), line_bytes.max(2048));
        if let Some(regex) = &self.compiled_regex {
            self.regex_scratch
                .prewarm_for_bytes(regex.state_count(), line_bytes);
        }
    }

    /// Limits the number of edits and cumulative inserted bytes of each [`Self::replace_all`].
    pub fn set_replace_budget(&mut self, max_matches: usize, max_output_bytes: usize) {
        self.max_replace_matches = max_matches;
        self.max_replace_output_bytes = max_output_bytes;
    }

    /// Sets the upper bound on document-wide indexed matches stored for overview rulers.
    pub fn set_max_indexed_matches(&mut self, max_matches: usize) {
        if self.max_indexed_matches != max_matches {
            self.max_indexed_matches = max_matches;
            self.index_key = None;
            self.indexed_matches.clear();
            self.scan_complete = !self.is_active();
            self.scan_truncated = false;
        }
    }

    /// Sets the total regex work budget per scan (shared across all index batches).
    pub fn set_step_budget(&mut self, steps: usize) {
        if self.step_budget != steps {
            self.step_budget = steps;
            self.invalidate_caches();
            self.scan_complete = !self.is_active();
        }
    }

    /// Outcome of the most recent scan, including cache hits.
    #[must_use]
    pub const fn last_scan_outcome(&self) -> ScanOutcome {
        self.last_outcome
    }

    /// Installs a new [`SearchQuery`], precompiling the KMP table or linear NFA immediately.
    ///
    /// Invalid regex patterns record [`Self::regex_error`] and return `Err` without panicking.
    pub fn set_query(&mut self, query: SearchQuery) -> Result<(), RegexError> {
        self.invalidate_caches();
        self.active_match = None;
        self.active_rope = None;
        self.regex_error = None;
        self.compiled_regex = None;
        self.literal_folded.clear();
        self.literal_kmp.clear();

        if query.is_empty() {
            self.query = None;
            self.scan_complete = true;
            return Ok(());
        }

        match &query {
            SearchQuery::Literal { needle, options } => {
                if options.case_sensitive {
                    self.literal_folded.push_str(needle);
                } else {
                    self.literal_folded
                        .extend(needle.chars().flat_map(char::to_lowercase));
                }
                self.literal_kmp = build_kmp_table(self.literal_folded.as_bytes());
                self.literal_scratch
                    .prewarm(self.literal_kmp.len().max(16), 2048);
            }
            SearchQuery::Regex { pattern, options } => {
                match LinearRegex::compile(
                    pattern,
                    RegexOptions::new(options.case_sensitive, options.whole_word),
                ) {
                    Ok(compiled) => {
                        self.regex_scratch.prewarm(compiled.state_count());
                        self.compiled_regex = Some(compiled);
                    }
                    Err(err) => {
                        self.regex_error = Some(err.clone());
                        self.query = Some(query);
                        self.scan_complete = true;
                        return Err(err);
                    }
                }
            }
        }
        self.query = Some(query);
        Ok(())
    }

    /// Clears the active query and all cached matches while retaining backing capacities.
    pub fn clear(&mut self) {
        self.query = None;
        self.compiled_regex = None;
        self.regex_error = None;
        self.literal_folded.clear();
        self.literal_kmp.clear();
        self.invalidate_caches();
        self.active_match = None;
        self.active_rope = None;
        self.scan_complete = true;
    }

    fn bind_snapshot(&mut self, rope: &Rope, revision: Option<u64>) {
        let stale = [&self.index_key, &self.window_key]
            .into_iter()
            .flatten()
            .any(|k| !k.rope.ptr_eq(rope) || revision.is_some_and(|rev| k.revision != rev));
        if stale || self.active_rope.as_ref().is_some_and(|r| !r.ptr_eq(rope)) {
            self.invalidate_caches();
            self.set_active_match(None);
        }
    }
    fn invalidate_caches(&mut self) {
        self.window_ranges.clear();
        self.window_key = None;
        self.query_gen = self.query_gen.wrapping_add(1);
        self.last_outcome = ScanOutcome::Complete;
        self.window_matches.clear();
        self.window_truncated = false;
        self.indexed_matches.clear();
        self.scan_cursor_line = 0;
        self.index_key = None;
        self.scan_complete = false;
        self.scan_truncated = false;
    }

    /// Returns whether an active, valid query is installed.
    #[inline]
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.query.is_some() && self.regex_error.is_none()
    }

    /// Returns whether the active query can match across `\n`/`\r` line breaks.
    #[inline]
    #[must_use]
    pub fn is_multiline_query(&self) -> bool {
        match self.query.as_ref() {
            Some(SearchQuery::Literal { needle, .. }) => needle.contains(['\n', '\r']),
            Some(SearchQuery::Regex { .. }) => self
                .compiled_regex
                .as_ref()
                .is_some_and(LinearRegex::can_match_newline),
            None => false,
        }
    }

    /// Borrows the current [`SearchQuery`], if any.
    #[inline]
    #[must_use]
    pub fn query(&self) -> Option<&SearchQuery> {
        self.query.as_ref()
    }

    /// Borrows the last regex compilation error, if any.
    #[inline]
    #[must_use]
    pub fn regex_error(&self) -> Option<&RegexError> {
        self.regex_error.as_ref()
    }

    /// Borrows the compiled linear NFA when a valid regex query is active.
    #[inline]
    #[must_use]
    pub fn compiled_regex(&self) -> Option<&LinearRegex> {
        self.compiled_regex.as_ref()
    }

    /// Matches cached inside the last synced visible line window.
    #[inline]
    #[must_use]
    pub fn window_matches(&self) -> &[SearchMatch] {
        &self.window_matches
    }

    /// Whether the visible window match list hit the per-frame safety cap.
    #[inline]
    #[must_use]
    pub const fn is_window_truncated(&self) -> bool {
        self.window_truncated
    }

    /// Currently active (focused) match highlighted with emphasis.
    #[inline]
    #[must_use]
    pub const fn active_match(&self) -> Option<SearchMatch> {
        self.active_match
    }

    /// Sets the active match explicitly (binding it to `rope` when provided via
    /// [`Self::set_active_match_for_rope`], or clearing rope binding for display-only use).
    #[inline]
    pub fn set_active_match(&mut self, active: Option<SearchMatch>) {
        self.active_match = active;
        self.active_rope = None;
    }

    /// Sets the active match explicitly bound to `rope`'s current snapshot.
    #[inline]
    pub fn set_active_match_for_rope(&mut self, rope: &Rope, active: Option<SearchMatch>) {
        self.bind_snapshot(rope, None);
        self.active_match = active;
        self.active_rope = active.map(|_| rope.clone());
    }

    /// Document-wide matches accumulated so far by [`Self::scan_document_incremental`].
    #[inline]
    #[must_use]
    pub fn indexed_matches(&self) -> &[SearchMatch] {
        &self.indexed_matches
    }

    /// Number of indexed document-wide matches found so far.
    #[inline]
    #[must_use]
    pub fn total_indexed_count(&self) -> usize {
        self.indexed_matches.len()
    }

    /// Whether indexing has finished or stopped at a limit. See [`Self::is_scan_truncated`].
    #[inline]
    #[must_use]
    pub const fn is_scan_complete(&self) -> bool {
        self.scan_complete
    }

    /// Whether the document-wide match index stopped early at the configured cap.
    #[inline]
    #[must_use]
    pub const fn is_scan_truncated(&self) -> bool {
        self.scan_truncated
    }

    /// Returns the zero-based index of [`Self::active_match`] inside [`Self::indexed_matches`],
    /// if present.
    #[must_use]
    pub fn active_match_index(&self) -> Option<usize> {
        let active = self.active_match?;
        self.indexed_matches
            .binary_search_by_key(&(active.start, active.end), |m| (m.start, m.end))
            .ok()
    }

    /// Synchronizes [`Self::window_matches`] for a single contiguous logical `line_range`.
    pub fn sync_window(&mut self, rope: &Rope, revision: u64, line_range: Range<usize>) {
        let slice = [line_range];
        self.sync_line_ranges(rope, revision, &slice, DEFAULT_MAX_WINDOW_MATCHES);
    }

    /// Synchronizes [`Self::window_matches`] over visible logical-line runs with a per-frame cap.
    /// Multiline regexes may read outside these runs to resolve crossing matches.
    pub fn sync_line_ranges(
        &mut self,
        rope: &Rope,
        revision: u64,
        ranges: &[Range<usize>],
        max_matches: usize,
    ) {
        let bytes = ranges
            .iter()
            .filter(|r| !r.is_empty() && r.start < rope.line_count())
            .map(|r| {
                rope.line_start_byte(r.start).unwrap_or(0)
                    ..rope.line_start_byte(r.end).unwrap_or(rope.len_bytes())
            });
        self.sync_ranges(rope, revision, bytes, max_matches);
    }
    /// Scan ordered, disjoint visible source intervals, excluding synthetic text.
    pub fn sync_byte_ranges(
        &mut self,
        rope: &Rope,
        revision: u64,
        ranges: &[Range<usize>],
        max_matches: usize,
    ) {
        let valid = ranges.iter().filter(|r| {
            r.start <= r.end
                && rope.is_valid_cursor_boundary(r.start)
                && rope.is_valid_cursor_boundary(r.end)
        });
        self.sync_ranges(rope, revision, valid.cloned(), max_matches);
    }
    fn sync_ranges(
        &mut self,
        rope: &Rope,
        revision: u64,
        ranges: impl Iterator<Item = Range<usize>> + Clone,
        max_matches: usize,
    ) {
        self.last_outcome = ScanOutcome::Complete;
        if !self.is_active() {
            return;
        }
        self.bind_snapshot(rope, Some(revision));
        let key = ScanKey::new(rope, revision, self.query_gen, max_matches);
        if self.window_key.as_ref().is_some_and(|k| k.matches(&key))
            && self.window_ranges.iter().cloned().eq(ranges.clone())
        {
            self.last_outcome = self.window_outcome;
            return;
        }
        self.window_key = Some(key);
        self.window_ranges.clear();
        self.window_ranges.extend(ranges.clone());
        self.window_matches.clear();
        let indexed = self.complete_index_for(rope)
            && self
                .compiled_regex
                .as_ref()
                .is_some_and(LinearRegex::can_match_newline);
        let mut remaining = self.step_budget;
        for Range { start, end } in ranges {
            self.literal_scratch.continuation = None;
            let final_range = end == rope.len_bytes();
            let mut visit = |m: SearchMatch| {
                // An empty match at the next line start belongs to that line's window.
                if m.start == end && !final_range {
                    return true;
                }
                push_match(&mut self.window_matches, max_matches, m)
            };
            if indexed {
                let first = self
                    .indexed_matches
                    .partition_point(|m| m.end <= start && m.start < start);
                for &m in &self.indexed_matches[first..] {
                    if m.start > end || (m.start == end && !final_range) {
                        break;
                    }
                    if !visit(m) {
                        self.last_outcome = ScanOutcome::Stopped;
                        break;
                    }
                }
            } else if let Some(regex) = &self.compiled_regex {
                self.last_outcome = regex.scan_window(
                    rope,
                    start..end,
                    final_range,
                    &mut self.regex_scratch,
                    remaining,
                    |caps| visit(caps.full_match().into()),
                );
                remaining -= self.regex_scratch.last_step_count();
            } else if let Some(SearchQuery::Literal { options, .. }) = &self.query {
                self.last_outcome = scan_literal_precompiled(
                    *options,
                    rope,
                    self.literal_folded.as_bytes(),
                    &self.literal_kmp,
                    start..end,
                    &mut self.literal_scratch,
                    visit,
                );
            }
            if !self.last_outcome.is_complete() {
                break;
            }
        }
        self.window_outcome = self.last_outcome;
        self.window_truncated = !self.window_outcome.is_complete();
    }

    /// Advances the document index by up to `line_budget` lines. Returns `true` when no
    /// more work is pending, including a truncated scan. Check [`Self::last_scan_outcome`]
    /// for completeness. Window synchronization and navigation use separate scratch.
    pub fn scan_document_incremental(
        &mut self,
        rope: &Rope,
        revision: u64,
        line_budget: usize,
    ) -> bool {
        if !self.is_active() {
            self.last_outcome = ScanOutcome::Complete;
            return true;
        }
        self.bind_snapshot(rope, Some(revision));
        let cap = self.max_indexed_matches;
        let key = ScanKey::new(rope, revision, self.query_gen, cap);
        if !self.index_key.as_ref().is_some_and(|k| k.matches(&key)) {
            self.index_key = Some(key);
            self.indexed_matches.clear();
            self.scan_cursor_line = 0;
            self.scan_complete = false;
            self.scan_truncated = false;
            self.index_literal.continuation = None;
            if let Some(regex) = &self.compiled_regex {
                regex.begin(&mut self.index_regex, 0..rope.len_bytes(), self.step_budget);
            }
        }
        if self.scan_complete {
            self.last_outcome = self.index_outcome;
            return true;
        }
        let total = rope.line_count();
        let end_line = self
            .scan_cursor_line
            .saturating_add(line_budget.max(1))
            .min(total);
        let pause =
            (end_line < total).then(|| rope.line_start_byte(end_line).unwrap_or(rope.len_bytes()));
        let mut capped = false;
        let mut visit = |m| {
            capped = !push_match(&mut self.indexed_matches, cap, m);
            !capped
        };
        let outcome = if let Some(regex) = &self.compiled_regex {
            regex.resume_rope(rope, &mut self.index_regex, pause, |caps| {
                visit(caps.full_match().into())
            })
        } else if let Some(SearchQuery::Literal { options, .. }) = &self.query {
            let start = rope.line_start_byte(self.scan_cursor_line).unwrap_or(0);
            scan_literal_precompiled(
                *options,
                rope,
                self.literal_folded.as_bytes(),
                &self.literal_kmp,
                start..pause.unwrap_or(rope.len_bytes()),
                &mut self.index_literal,
                visit,
            )
        } else {
            ScanOutcome::Cancelled
        };
        self.scan_cursor_line = end_line;
        self.scan_truncated = capped
            || matches!(
                outcome,
                ScanOutcome::BudgetExceeded | ScanOutcome::Cancelled
            );
        self.scan_complete = pause.is_none() || self.scan_truncated;
        if self.scan_complete && !self.scan_truncated && self.window_truncated {
            self.window_key = None;
        }
        self.index_outcome = if self.scan_complete {
            outcome
        } else {
            ScanOutcome::Stopped
        };
        self.last_outcome = self.index_outcome;
        self.scan_complete
    }

    /// Finds the next non-overlapping match starting at or after `from_byte`, wrapping once.
    pub fn find_next(&mut self, rope: &Rope, from_byte: usize) -> Option<SearchMatch> {
        self.navigate(rope, from_byte, false)
    }

    /// Finds the previous non-overlapping match ending at or before `from_byte`, wrapping once.
    pub fn find_prev(&mut self, rope: &Rope, from_byte: usize) -> Option<SearchMatch> {
        self.navigate(rope, from_byte, true)
    }

    fn complete_index_for(&self, rope: &Rope) -> bool {
        self.scan_complete
            && !self.scan_truncated
            && self.index_outcome.is_complete()
            && self
                .index_key
                .as_ref()
                .is_some_and(|key| key.rope.ptr_eq(rope) && key.query_gen == self.query_gen)
    }

    fn navigate(&mut self, rope: &Rope, from: usize, backwards: bool) -> Option<SearchMatch> {
        self.bind_snapshot(rope, None);
        let from = from.min(rope.len_bytes());
        let skip_empty = self.active_match == Some(SearchMatch::new(from, from))
            && self.active_rope.as_ref().is_some_and(|r| r.ptr_eq(rope));
        self.navigate_from(rope, from, backwards, skip_empty)
    }

    fn navigate_from(
        &mut self,
        rope: &Rope,
        from: usize,
        backwards: bool,
        skip_empty: bool,
    ) -> Option<SearchMatch> {
        self.literal_scratch.continuation = None;
        if self.complete_index_for(rope) {
            let hits = &self.indexed_matches;
            let result = if backwards {
                let i = hits.partition_point(|m| {
                    m.end < from || (m.end == from && !(skip_empty && m.start == from))
                });
                hits[..i].last().or(hits.last())
            } else {
                let i = hits.partition_point(|m| {
                    m.start < from || (skip_empty && m.start == from && m.end == from)
                });
                hits.get(i).or(hits.first())
            }
            .copied();
            self.last_outcome = ScanOutcome::Complete;
            self.set_active_match_for_rope(rope, result);
            return result;
        }
        let mut wrap = None;
        let mut found = None;
        let mut previous_end = 0;
        let mut visit = |m: SearchMatch| {
            if m.start < previous_end {
                return true;
            }
            previous_end = m.end;
            if backwards || wrap.is_none() {
                wrap = Some(m);
            }
            if skip_empty && m.start == from && m.end == from {
                return true;
            }
            if backwards {
                if m.end <= from {
                    found = Some(m);
                } else if found.is_some() {
                    return false;
                }
            } else if m.start >= from {
                found = Some(m);
                return false;
            }
            true
        };
        self.last_outcome = if let Some(regex) = &self.compiled_regex {
            regex.scan_rope(
                rope,
                0..rope.len_bytes(),
                &mut self.regex_scratch,
                self.step_budget,
                |caps| visit(caps.full_match().into()),
            )
        } else if let Some(SearchQuery::Literal { options, .. }) = &self.query {
            scan_literal_precompiled(
                *options,
                rope,
                self.literal_folded.as_bytes(),
                &self.literal_kmp,
                0..rope.len_bytes(),
                &mut self.literal_scratch,
                visit,
            )
        } else {
            ScanOutcome::Complete
        };
        let result = match self.last_outcome {
            ScanOutcome::Complete => found.or(wrap),
            ScanOutcome::Stopped => found,
            _ => None,
        };
        self.set_active_match_for_rope(rope, result);
        result
    }

    /// Replaces the currently active match (expanding `$0`, `$1`..`$9`, `${n}`, `$&`, `$$` in regex
    /// mode) as one atomic [`EditorDocument`] transaction and advances to the next match.
    ///
    /// Rejects stale matches when `doc` has been mutated since [`Self::active_match`] was resolved
    /// (clearing stale state and returning `Ok(false)` instead of corrupting text or emitting raw
    /// `$1` templates).
    pub fn replace_active(
        &mut self,
        doc: &mut EditorDocument,
        replacement: &str,
        time_ms: u64,
    ) -> Result<bool, ChangeError> {
        self.bind_snapshot(doc.rope(), Some(doc.revision()));
        let Some(active) = self.active_match else {
            return Ok(false);
        };
        // Reject stale match if the document changed since `active_match` was computed.
        let rope_matches = self
            .active_rope
            .as_ref()
            .is_some_and(|bound| bound.ptr_eq(doc.rope()));
        if !rope_matches
            || active.start > active.end
            || active.end > doc.rope().len_bytes()
            || !doc.rope().is_valid_cursor_boundary(active.start)
            || !doc.rope().is_valid_cursor_boundary(active.end)
        {
            self.active_match = None;
            self.active_rope = None;
            self.invalidate_caches();
            return Ok(false);
        }

        self.replace_scratch.clear();
        let text_to_insert: &str = match self.query.as_ref() {
            Some(SearchQuery::Literal { needle, options }) => {
                // Verify the matched range still satisfies the literal query.
                let mut verified = false;
                options.scan(doc.rope(), needle, active.start..active.end, |m| {
                    if m == active {
                        verified = true;
                        return false;
                    }
                    true
                });
                if !verified {
                    self.active_match = None;
                    self.active_rope = None;
                    self.invalidate_caches();
                    return Ok(false);
                }
                replacement
            }
            Some(SearchQuery::Regex { .. }) => {
                let Some(regex) = self.compiled_regex.as_ref() else {
                    self.active_match = None;
                    self.active_rope = None;
                    return Ok(false);
                };
                let mut matched = None;
                self.last_outcome = regex.scan_rope(
                    doc.rope(),
                    active.start..doc.rope().len_bytes(),
                    &mut self.regex_scratch,
                    self.step_budget,
                    |caps| {
                        if caps.full_match() == active.range() {
                            matched = Some(caps);
                        }
                        false
                    },
                );
                let Some(caps) = matched else {
                    self.set_active_match(None);
                    return Ok(false);
                };
                caps.expand_rope_replacement(doc.rope(), replacement, &mut self.replace_scratch);
                &self.replace_scratch
            }
            None => return Ok(false),
        };

        let inserted_len = text_to_insert.len();
        let edit = active.build_replace(doc.rope(), text_to_insert)?;
        doc.apply_edit(edit, time_ms)?;
        self.invalidate_caches();
        let next = active.start + inserted_len;
        let empty = active.start == active.end;
        let found = self.navigate_from(doc.rope(), next, false, empty);
        // A wrap to the only match would keep inserting at the same boundary forever.
        if empty && found == Some(SearchMatch::new(next, next)) {
            self.set_active_match(None);
        }
        Ok(true)
    }

    /// Replaces every match across the document in one atomic [`crate::UndoHistory`] transaction
    /// (with capture-group template expansion in regex mode) without flattening the backing [`Rope`].
    pub fn replace_all(
        &mut self,
        doc: &mut EditorDocument,
        replacement: &str,
        time_ms: u64,
    ) -> Result<usize, ReplaceError> {
        self.bind_snapshot(doc.rope(), Some(doc.revision()));
        self.last_outcome = ScanOutcome::Complete;
        let plan = self
            .plan_replace_all(doc.rope(), replacement)
            .inspect_err(|err| {
                self.last_outcome = if let ReplaceError::Incomplete(reason) = err {
                    *reason
                } else {
                    ScanOutcome::Stopped
                };
            })?;
        let Some((count, edit)) = plan else {
            return Ok(0);
        };
        doc.apply_edit(edit, time_ms)?;
        self.invalidate_caches();
        self.set_active_match(None);
        Ok(count)
    }
    /// Builds a budgeted, capture-expanded replacement without mutating the session or document.
    pub fn plan_replace_all(
        &self,
        rope: &Rope,
        replacement: &str,
    ) -> Result<Option<(usize, MultiCursorEdit)>, ReplaceError> {
        if !self.is_active() {
            return Ok(None);
        }

        let mut spans = Vec::new();
        let mut inserted = String::new();
        let limit = self.max_replace_output_bytes.min(crate::MAX_ROPE_BYTES);
        let max_matches = self.max_replace_matches;
        let outcome = if let Some(regex) = &self.compiled_regex {
            regex.scan_rope(
                rope,
                0..rope.len_bytes(),
                &mut RegexScratch::new(),
                self.step_budget,
                |caps| {
                    let start = inserted.len();
                    if spans.len() >= max_matches {
                        return false;
                    }
                    let Some(len) = caps.replacement_len(replacement, limit - start) else {
                        return false;
                    };
                    if spans.try_reserve(1).is_err() || inserted.try_reserve(len).is_err() {
                        return false;
                    }
                    caps.expand_rope_replacement(rope, replacement, &mut inserted);
                    spans.push((caps.full_match(), start..inserted.len()));
                    true
                },
            )
        } else if let Some(SearchQuery::Literal { options, .. }) = &self.query {
            let mut end = 0;
            scan_literal_precompiled(
                *options,
                rope,
                self.literal_folded.as_bytes(),
                &self.literal_kmp,
                0..rope.len_bytes(),
                &mut LiteralScratch::default(),
                |m| {
                    if m.start >= end {
                        if spans.len() >= max_matches
                            || (spans.len() + 1)
                                .checked_mul(replacement.len())
                                .is_none_or(|n| n > limit)
                            || spans.try_reserve(1).is_err()
                        {
                            return false;
                        }
                        spans.push((m.range(), 0..replacement.len()));
                        end = m.end;
                    }
                    true
                },
            )
        } else {
            return Ok(None);
        };
        if outcome == ScanOutcome::Stopped {
            return Err(ReplaceError::OutputBudgetExceeded);
        }
        if !outcome.is_complete() {
            return Err(ReplaceError::Incomplete(outcome));
        }
        let count = spans.len();
        if count == 0 {
            return Ok(None);
        }
        let output = if self.compiled_regex.is_some() {
            inserted.as_str()
        } else {
            replacement
        };
        let edits = spans
            .iter()
            .map(|(range, text)| TextEdit::replace(range.start, range.end, &output[text.clone()]));
        let changes = ChangeSet::from_edits(rope.len_bytes(), edits)?;
        let mut removed = 0;
        let mut added = 0;
        let carets: Vec<_> = spans
            .iter()
            .map(|(range, text)| {
                added += text.len();
                let caret = range.start - removed + added;
                removed += range.len();
                caret
            })
            .collect();
        let selection =
            crate::selection::finalize_post_edit_carets(rope, &changes, &carets, count - 1)?;
        Ok(Some((count, MultiCursorEdit { changes, selection })))
    }
    /// Returns the slice of cached window matches intersecting `line_bytes` in `O(log W)` with `0 B`.
    #[must_use]
    pub fn window_matches_intersecting(&self, line_bytes: Range<usize>) -> &[SearchMatch] {
        if self.window_matches.is_empty() || line_bytes.start >= line_bytes.end {
            return &[];
        }
        let start = self
            .window_matches
            .partition_point(|m| m.end <= line_bytes.start && m.start < line_bytes.start);
        let end = self
            .window_matches
            .partition_point(|m| m.start < line_bytes.end);
        if start < end {
            &self.window_matches[start..end]
        } else {
            &[]
        }
    }
}

/// Cooperative scan over a frozen snapshot. The same Pike frontier and literal
/// KMP ring survive each yield, including tentative matches spanning lines.
#[derive(Debug)]
pub struct SearchStepper {
    rope: Rope,
    session: SearchSession,
    offset: usize,
    scalar_credit: usize,
    high_water: usize,
    used: crate::StepBudget,
    done: Option<ScanOutcome>,
}
impl SearchStepper {
    /// Compiles the query once and binds it to a persistent snapshot.
    pub fn new(rope: &Rope, query: SearchQuery) -> Result<Self, RegexError> {
        let mut session = SearchSession::new();
        session.set_query(query)?;
        if let Some(regex) = &session.compiled_regex {
            regex.begin(
                &mut session.index_regex,
                0..rope.len_bytes(),
                session.step_budget,
            );
        }
        Ok(Self {
            rope: rope.clone(),
            session,
            offset: 0,
            scalar_credit: 0,
            high_water: 0,
            used: crate::StepBudget::new(0, 0, 0),
            done: None,
        })
    }
    /// Finalized matches only, in document order.
    pub fn matches(&self) -> &[SearchMatch] {
        self.session.indexed_matches()
    }
    /// Logical line breaks, input bytes and dispatches charged by the last call.
    pub fn last_work(&self) -> crate::StepBudget {
        self.used
    }
    /// Advances through at most one cooperative slice.
    pub fn step(&mut self, budget: crate::StepBudget) -> crate::StepResult<ScanOutcome> {
        use crate::StepResult;
        self.used = crate::StepBudget::new(0, 0, 0);
        if let Some(done) = self.done {
            return StepResult::Done(done);
        }
        let rope = &self.rope;
        let total_lines = rope.line_count();
        if !budget.paused() {
            let s = &mut self.session;
            let mut capped = false;
            let mut visit = |m| {
                capped = !push_match(&mut s.indexed_matches, s.max_indexed_matches, m);
                !capped
            };
            let status = if let Some(regex) = &s.compiled_regex {
                s.index_regex.set_slice(budget);
                let status = regex.resume_rope(rope, &mut s.index_regex, None, |caps| {
                    visit(caps.full_match().into())
                });
                let remaining = s.index_regex.remaining_slice();
                self.used = crate::StepBudget::new(
                    budget.max_lines - remaining.max_lines,
                    budget.max_bytes - remaining.max_bytes,
                    budget.max_steps - remaining.max_steps,
                );
                self.offset = s.index_regex.position();
                status
            } else if let Some(SearchQuery::Literal { options, .. }) = &s.query {
                // Feed one scalar at a time, retaining the KMP ring across calls.
                // Only full matches need a grapheme boundary check. A cluster
                // may span any number of slices without a scratch copy.
                let state = &mut s.index_literal;
                let pat = s.literal_folded.as_bytes();
                state.starts.resize(pat.len(), None);
                let mut cursor = state.continuation.take().unwrap_or_default();
                'scalars: while self.offset < rope.len_bytes()
                    && self.used.max_lines < budget.max_lines
                {
                    let remaining = (budget.max_bytes - self.used.max_bytes)
                        .min(budget.max_steps - self.used.max_steps);
                    if remaining == 0 {
                        break;
                    }
                    let at = self.offset;
                    let ch = rope.char_at(at).unwrap();
                    let take = (ch.len_utf8() - self.scalar_credit).min(remaining);
                    self.scalar_credit += take;
                    self.used.max_bytes += take;
                    self.used.max_steps += take;
                    if self.scalar_credit < ch.len_utf8() {
                        break;
                    }
                    self.scalar_credit = 0;
                    self.offset += ch.len_utf8();
                    if ch == '\n' || ch == '\r' && rope.byte_at(self.offset) != Some(b'\n') {
                        self.used.max_lines += 1;
                    }
                    state.lower.clear();
                    if options.case_sensitive {
                        state.lower.push(ch);
                    } else {
                        state.lower.extend(ch.to_lowercase());
                    }
                    for (i, byte) in state.lower.bytes().enumerate() {
                        if let Some(start) = cursor.feed(
                            byte,
                            (i == 0).then_some(at),
                            pat,
                            &s.literal_kmp,
                            &mut state.starts,
                        ) && i + 1 == state.lower.len()
                            && snap_grapheme_floor_rope(rope, start) == start
                            && snap_grapheme_floor_rope(rope, self.offset) == self.offset
                            && !(options.whole_word
                                && (rope.char_before(start).is_some_and(is_word_char)
                                    || rope.char_at(self.offset).is_some_and(is_word_char)))
                            && !visit(SearchMatch::new(start, self.offset))
                        {
                            break 'scalars;
                        }
                    }
                }
                state.continuation = Some(cursor);
                if capped || self.offset < rope.len_bytes() {
                    ScanOutcome::Stopped
                } else {
                    ScanOutcome::Complete
                }
            } else {
                ScanOutcome::Complete
            };
            self.high_water = self.high_water.max(self.offset);
            if capped || status != ScanOutcome::Stopped {
                self.done = Some(status);
                return StepResult::Done(status);
            }
        }
        StepResult::Yielded {
            processed_lines: rope.byte_to_line(self.high_water),
            total_lines,
            scanned_bytes: self.high_water,
        }
    }
}

impl crate::EditorStore {
    /// Plans and submits all replacements as one transaction. Returns the planned match count.
    pub fn replace_all(
        &mut self,
        key: crate::ViewKey,
        session: &SearchSession,
        replacement: &str,
        time_ms: u64,
    ) -> Result<(usize, crate::TransactionOutcome), ReplaceError> {
        let view = self.view(key).ok_or(ReplaceError::Transaction(
            crate::TransactionError::InvalidHandle,
        ))?;
        let doc = self.document(view.document()).unwrap();
        let Some((count, edit)) = session.plan_replace_all(doc.rope(), replacement)? else {
            return Ok((0, crate::TransactionOutcome::Unchanged));
        };
        Ok((
            count,
            self.submit_edit(key, edit, time_ms)
                .map_err(ReplaceError::Transaction)?,
        ))
    }
}
