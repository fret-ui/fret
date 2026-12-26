//! Streaming literal and ReDoS-proof linear NFA regex search with original byte coordinates.
//!
//! Neither [`SearchOptions`] nor [`SearchSession`] ever flattens a backing [`Rope`] into a
//! contiguous `String`; both literal KMP scanning and linear-time Thompson NFA regex matching
//! stream bounded chunks or individual logical lines, with cached tables and reusable scratch
//! buffers so steady-state scrolling with an active search incurs `0 B` heap allocations.

use std::ops::Range;

use crate::{
    ChangeError, ChangeSet, EditorDocument, HistoryGroupKind, MultiCursorEdit, Rope,
    SelectionRange, SelectionSet, TextEdit,
    regex_nfa::{LinearRegex, RegexError, RegexOptions, RegexScratch},
    rope::build_kmp_table,
    selection::{
        is_word_char, next_grapheme_boundary_rope, prev_grapheme_boundary_rope,
        snap_grapheme_floor_rope,
    },
};

/// Default maximum number of document-wide matches indexed for overview rulers and counts.
pub const DEFAULT_MAX_INDEXED_MATCHES: usize = 100_000;
/// Default upper bound on matches projected into a single visible viewport window.
pub const DEFAULT_MAX_WINDOW_MATCHES: usize = 4_096;
/// Bounded window chunk size for cross-line regex scanning (never flattens a 100k-line `Rope`).
const MULTILINE_REGEX_CHUNK_BYTES: usize = 32 * 1024;
/// Overlap retained across adjacent multiline regex chunks so cross-boundary matches are preserved.
const MULTILINE_REGEX_OVERLAP_BYTES: usize = 4 * 1024;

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
        SelectionSet::single(SelectionRange::new(self.start, self.end))
            .build_insert_text(rope, text)
    }
}

#[derive(Debug, Clone, Default)]
struct LiteralScratch {
    starts: Vec<Option<usize>>,
    scratch: String,
    lower: String,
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
) {
    if pat.is_empty() || range.is_empty() || range.start >= rope.len_bytes() {
        return;
    }
    let start = snap_grapheme_floor_rope(rope, range.start);
    let end = snap_grapheme_floor_rope(rope, range.end.min(rope.len_bytes()));
    if end <= start {
        return;
    }
    state.starts.clear();
    state.starts.resize(pat.len(), None);
    state.scratch.clear();
    state.lower.clear();

    let (mut index, mut matched, mut pos) = (0, 0, start);
    let mut before = if options.whole_word && start > 0 {
        rope.char_at(prev_grapheme_boundary_rope(rope, start))
    } else {
        None
    };
    let Ok(mut chunks) = rope.chunks_in(start..end) else {
        return;
    };
    while let Some(chunk) = chunks.next() {
        state.scratch.push_str(chunk);
        let mut used = 0;
        while let Some(cluster) = fret_core::text::next_reveal_grapheme(&state.scratch[used..]) {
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
                state.starts[index] = (i == 0
                    && pos >= range.start
                    && !(options.whole_word && before.is_some_and(is_word_char)))
                .then_some(pos);
                index = (index + 1) % pat.len();
                while matched > 0 && pat[matched] != byte {
                    matched = table[matched - 1];
                }
                if pat[matched] == byte {
                    matched += 1;
                }
                if matched == pat.len() {
                    matched = table[matched - 1];
                    if i + 1 == bytes.len()
                        && let Some(from) = state.starts[index]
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
                            return;
                        }
                    }
                }
            }
            before = cluster.chars().next();
            used += cluster.len();
            pos += cluster.len();
        }
        state.scratch.clear();
    }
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
    window_revision: u64,
    window_matches: Vec<SearchMatch>,
    window_truncated: bool,

    active_match: Option<SearchMatch>,
    active_rope: Option<Rope>,

    indexed_matches: Vec<SearchMatch>,
    max_indexed_matches: usize,
    scan_cursor_line: usize,
    scan_revision: u64,
    scan_complete: bool,
    scan_truncated: bool,

    line_scratch: String,
    regex_scratch: RegexScratch,
    replace_scratch: String,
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
            window_revision: 0,
            window_matches: Vec::new(),
            window_truncated: false,
            active_match: None,
            active_rope: None,
            indexed_matches: Vec::new(),
            max_indexed_matches: DEFAULT_MAX_INDEXED_MATCHES,
            scan_cursor_line: 0,
            scan_revision: 0,
            scan_complete: true,
            scan_truncated: false,
            line_scratch: String::new(),
            regex_scratch: RegexScratch::new(),
            replace_scratch: String::new(),
        }
    }

    /// Pre-warms scratch, KMP, regex, and window match capacities so steady-state frame sync
    /// allocates `0 B` even while a search query is active.
    pub fn prewarm(&mut self, line_bytes: usize, window_matches: usize) {
        if self.line_scratch.capacity() < line_bytes {
            self.line_scratch
                .reserve(line_bytes - self.line_scratch.len());
        }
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
            self.regex_scratch.prewarm(regex.state_count());
        }
    }

    /// Sets the upper bound on document-wide indexed matches stored for overview rulers.
    pub fn set_max_indexed_matches(&mut self, max_matches: usize) {
        self.max_indexed_matches = max_matches.max(1);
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

    fn invalidate_caches(&mut self) {
        self.window_ranges.clear();
        self.window_revision = 0;
        self.window_matches.clear();
        self.window_truncated = false;
        self.indexed_matches.clear();
        self.scan_cursor_line = 0;
        self.scan_revision = 0;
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
        if active.is_none() {
            self.active_rope = None;
        }
    }

    /// Sets the active match explicitly bound to `rope`'s current snapshot.
    #[inline]
    pub fn set_active_match_for_rope(&mut self, rope: &Rope, active: Option<SearchMatch>) {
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

    /// Whether [`Self::scan_document_incremental`] has reached the end of the document.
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

    /// Synchronizes [`Self::window_matches`] over disjoint visible logical-line runs (skipping
    /// collapsed fold bodies completely!) with an explicit per-frame match cap (`0 B` once warmed).
    pub fn sync_line_ranges(
        &mut self,
        rope: &Rope,
        revision: u64,
        ranges: &[Range<usize>],
        max_matches: usize,
    ) {
        if !self.is_active() {
            if !self.window_matches.is_empty() {
                self.window_matches.clear();
            }
            self.window_ranges.clear();
            self.window_revision = revision;
            self.window_truncated = false;
            return;
        }
        let total = rope.line_count();
        let cap = max_matches.max(1);

        // Fast-path identity check (`0 B` when revision and ranges are unchanged).
        if self.window_revision == revision
            && self.window_ranges.len() == ranges.len()
            && self.window_ranges.iter().zip(ranges).all(|(cached, req)| {
                let s = req.start.min(total);
                let e = req.end.min(total).max(s);
                *cached == (s..e)
            })
        {
            return;
        }

        self.window_ranges.clear();
        for req in ranges {
            let s = req.start.min(total);
            let e = req.end.min(total).max(s);
            if s < e {
                self.window_ranges.push(s..e);
            }
        }
        self.window_revision = revision;
        self.window_matches.clear();
        self.window_truncated = false;

        let is_multiline = self.is_multiline_query();
        let mut idx = 0usize;
        while idx < self.window_ranges.len() && !self.window_truncated {
            let line_run = self.window_ranges[idx].clone();
            idx += 1;
            let start_byte = rope.line_start_byte(line_run.start).unwrap_or(0);
            let end_byte = if line_run.end < total {
                rope.line_start_byte(line_run.end)
                    .unwrap_or_else(|| rope.len_bytes())
            } else {
                rope.len_bytes()
            };

            match self.query.as_ref() {
                Some(SearchQuery::Literal { options, .. }) => {
                    let opts = *options;
                    scan_literal_precompiled(
                        opts,
                        rope,
                        self.literal_folded.as_bytes(),
                        &self.literal_kmp,
                        start_byte..end_byte,
                        &mut self.literal_scratch,
                        |m| {
                            if self
                                .window_matches
                                .last()
                                .is_none_or(|prev| prev.end <= m.start)
                            {
                                if self.window_matches.len() >= cap {
                                    self.window_truncated = true;
                                    return false;
                                }
                                self.window_matches.push(m);
                            }
                            true
                        },
                    );
                }
                Some(SearchQuery::Regex { .. }) => {
                    if is_multiline {
                        self.scan_multiline_regex_window(rope, start_byte..end_byte, cap);
                    } else if let Some(regex) = self.compiled_regex.as_ref() {
                        for line_idx in line_run {
                            if self.window_matches.len() >= cap {
                                self.window_truncated = true;
                                break;
                            }
                            let Some(line_start) = rope.line_start_byte(line_idx) else {
                                continue;
                            };
                            let _ = rope.write_line_to(line_idx, false, &mut self.line_scratch);
                            let mut hit_cap = false;
                            regex.find_all_with_scratch(
                                &self.line_scratch,
                                &mut self.regex_scratch,
                                |caps| {
                                    if self.window_matches.len() >= cap {
                                        hit_cap = true;
                                        return false;
                                    }
                                    let r = caps.full_match();
                                    self.window_matches.push(SearchMatch::new(
                                        line_start + r.start,
                                        line_start + r.end,
                                    ));
                                    true
                                },
                            );
                            if hit_cap {
                                self.window_truncated = true;
                                break;
                            }
                        }
                    }
                }
                None => {}
            }
        }
    }

    fn scan_multiline_regex_window(&mut self, rope: &Rope, byte_range: Range<usize>, cap: usize) {
        let Some(regex) = self.compiled_regex.as_ref() else {
            return;
        };
        let mut cursor = snap_grapheme_floor_rope(rope, byte_range.start.min(rope.len_bytes()));
        let limit = snap_grapheme_floor_rope(rope, byte_range.end.min(rope.len_bytes()));
        while cursor < limit && !self.window_truncated {
            let chunk_end = snap_grapheme_floor_rope(
                rope,
                cursor
                    .saturating_add(MULTILINE_REGEX_CHUNK_BYTES)
                    .min(limit),
            );
            let effective_end = if chunk_end <= cursor {
                next_grapheme_boundary_rope(rope, cursor).min(limit)
            } else {
                chunk_end
            };
            self.line_scratch.clear();
            if let Ok(slice) = rope.slice(cursor..effective_end) {
                slice.append_to(&mut self.line_scratch);
            }
            let mut hit_cap = false;
            regex.find_all_with_scratch(&self.line_scratch, &mut self.regex_scratch, |caps| {
                let r = caps.full_match();
                let abs = SearchMatch::new(cursor + r.start, cursor + r.end);
                if self.window_matches.last().is_none_or(|prev| {
                    abs.start >= prev.end && (abs.start > prev.start || abs.end > prev.end)
                }) {
                    if self.window_matches.len() >= cap {
                        hit_cap = true;
                        return false;
                    }
                    self.window_matches.push(abs);
                }
                true
            });
            if hit_cap {
                self.window_truncated = true;
                break;
            }
            if effective_end >= limit {
                break;
            }
            let advance = effective_end
                .saturating_sub(MULTILINE_REGEX_OVERLAP_BYTES)
                .max(cursor + 1);
            cursor = snap_grapheme_floor_rope(rope, advance);
        }
    }

    /// Advances the incremental document-wide match index by at most `line_budget` logical lines,
    /// preserving cross-batch overlap for multiline queries and returning `true` once complete.
    pub fn scan_document_incremental(
        &mut self,
        rope: &Rope,
        revision: u64,
        line_budget: usize,
    ) -> bool {
        if !self.is_active() {
            self.scan_complete = true;
            return true;
        }
        if self.scan_revision != revision {
            self.indexed_matches.clear();
            self.scan_cursor_line = 0;
            self.scan_revision = revision;
            self.scan_complete = false;
            self.scan_truncated = false;
        }
        if self.scan_complete {
            return true;
        }

        let total_lines = rope.line_count();
        let budget = line_budget.max(1);
        let end_line = self
            .scan_cursor_line
            .saturating_add(budget)
            .min(total_lines);
        let is_multiline = self.is_multiline_query();

        let raw_start_byte = rope.line_start_byte(self.scan_cursor_line).unwrap_or(0);
        let end_byte = if end_line < total_lines {
            rope.line_start_byte(end_line)
                .unwrap_or_else(|| rope.len_bytes())
        } else {
            rope.len_bytes()
        };

        // For multiline patterns, step back slightly so cross-batch matches are never split.
        let overlap = if is_multiline && self.scan_cursor_line > 0 {
            self.literal_folded.len().max(MULTILINE_REGEX_OVERLAP_BYTES)
        } else {
            0
        };
        let min_unconsumed_start = self
            .indexed_matches
            .last()
            .map_or(0, |m| if m.end > m.start { m.end } else { m.end + 1 });
        let scan_start_byte = if overlap > 0 {
            snap_grapheme_floor_rope(
                rope,
                raw_start_byte
                    .saturating_sub(overlap)
                    .max(min_unconsumed_start),
            )
        } else {
            raw_start_byte
        };

        match self.query.as_ref() {
            Some(SearchQuery::Literal { options, .. }) => {
                let opts = *options;
                scan_literal_precompiled(
                    opts,
                    rope,
                    self.literal_folded.as_bytes(),
                    &self.literal_kmp,
                    scan_start_byte..end_byte,
                    &mut self.literal_scratch,
                    |m| {
                        if self
                            .indexed_matches
                            .last()
                            .is_none_or(|prev| prev.end <= m.start)
                        {
                            if self.indexed_matches.len() >= self.max_indexed_matches {
                                self.scan_truncated = true;
                                return false;
                            }
                            self.indexed_matches.push(m);
                        }
                        true
                    },
                );
            }
            Some(SearchQuery::Regex { .. }) => {
                if is_multiline {
                    self.scan_multiline_regex_into_index(rope, scan_start_byte..end_byte);
                } else if let Some(regex) = self.compiled_regex.as_ref() {
                    for line_idx in self.scan_cursor_line..end_line {
                        let Some(line_start) = rope.line_start_byte(line_idx) else {
                            continue;
                        };
                        let _ = rope.write_line_to(line_idx, false, &mut self.line_scratch);
                        let mut capped = false;
                        regex.find_all_with_scratch(
                            &self.line_scratch,
                            &mut self.regex_scratch,
                            |caps| {
                                if self.indexed_matches.len() >= self.max_indexed_matches {
                                    capped = true;
                                    return false;
                                }
                                let r = caps.full_match();
                                self.indexed_matches.push(SearchMatch::new(
                                    line_start + r.start,
                                    line_start + r.end,
                                ));
                                true
                            },
                        );
                        if capped {
                            self.scan_truncated = true;
                            break;
                        }
                    }
                }
            }
            None => {}
        }

        self.scan_cursor_line = end_line;
        if self.scan_cursor_line >= total_lines || self.scan_truncated {
            self.scan_complete = true;
        }
        self.scan_complete
    }

    fn scan_multiline_regex_into_index(&mut self, rope: &Rope, byte_range: Range<usize>) {
        let Some(regex) = self.compiled_regex.as_ref() else {
            return;
        };
        let mut cursor = snap_grapheme_floor_rope(rope, byte_range.start.min(rope.len_bytes()));
        let limit = snap_grapheme_floor_rope(rope, byte_range.end.min(rope.len_bytes()));
        while cursor < limit && !self.scan_truncated {
            let chunk_end = snap_grapheme_floor_rope(
                rope,
                cursor
                    .saturating_add(MULTILINE_REGEX_CHUNK_BYTES)
                    .min(limit),
            );
            let effective_end = if chunk_end <= cursor {
                next_grapheme_boundary_rope(rope, cursor).min(limit)
            } else {
                chunk_end
            };
            self.line_scratch.clear();
            if let Ok(slice) = rope.slice(cursor..effective_end) {
                slice.append_to(&mut self.line_scratch);
            }
            let mut capped = false;
            regex.find_all_with_scratch(&self.line_scratch, &mut self.regex_scratch, |caps| {
                let r = caps.full_match();
                let abs = SearchMatch::new(cursor + r.start, cursor + r.end);
                if self.indexed_matches.last().is_none_or(|prev| {
                    abs.start >= prev.end && (abs.start > prev.start || abs.end > prev.end)
                }) {
                    if self.indexed_matches.len() >= self.max_indexed_matches {
                        capped = true;
                        return false;
                    }
                    self.indexed_matches.push(abs);
                }
                true
            });
            if capped {
                self.scan_truncated = true;
                break;
            }
            if effective_end >= limit {
                break;
            }
            let advance = effective_end
                .saturating_sub(MULTILINE_REGEX_OVERLAP_BYTES)
                .max(cursor + 1);
            cursor = snap_grapheme_floor_rope(rope, advance);
        }
    }

    /// Finds the next match at or after `from_byte` (wrapping once around EOF) without flattening
    /// `rope`, advancing past an active zero-width match so repeated calls never stick, and binds
    /// [`Self::active_match`] to `rope`.
    pub fn find_next(&mut self, rope: &Rope, from_byte: usize) -> Option<SearchMatch> {
        if !self.is_active() {
            self.active_match = None;
            self.active_rope = None;
            return None;
        }
        let doc_len = rope.len_bytes();
        let mut clamped_from = snap_grapheme_floor_rope(rope, from_byte.min(doc_len));

        // Zero-width progression (P2-01): if sitting directly on the previous zero-width active
        // match on the same rope, advance by one valid cursor boundary (wrapping once at EOF).
        if let Some(prev) = self.active_match
            && prev.start == prev.end
            && prev.start == clamped_from
            && self.active_rope.as_ref().is_some_and(|r| r.ptr_eq(rope))
        {
            if clamped_from < doc_len {
                clamped_from = next_grapheme_boundary_rope(rope, clamped_from);
            } else {
                clamped_from = 0;
            }
        }

        let is_multiline = self.is_multiline_query();
        let found = match self.query.as_ref()? {
            SearchQuery::Literal { needle, options } => {
                options.find_next(rope, needle, clamped_from)
            }
            SearchQuery::Regex { .. } => {
                if is_multiline {
                    self.find_next_multiline_regex(rope, clamped_from)
                } else {
                    self.find_next_regex_lines(rope, clamped_from)
                }
            }
        };
        self.active_match = found;
        self.active_rope = found.map(|_| rope.clone());
        found
    }

    /// Finds the previous match ending at or before `from_byte` (wrapping once around BOF) without
    /// flattening `rope`, stepping past an active zero-width match, and binds [`Self::active_match`]
    /// to `rope`.
    pub fn find_prev(&mut self, rope: &Rope, from_byte: usize) -> Option<SearchMatch> {
        if !self.is_active() {
            self.active_match = None;
            self.active_rope = None;
            return None;
        }
        let doc_len = rope.len_bytes();
        let clamped_from = snap_grapheme_floor_rope(rope, from_byte.min(doc_len));
        let strict_before = self.active_match.is_some_and(|prev| {
            prev.start == prev.end
                && prev.start == clamped_from
                && self.active_rope.as_ref().is_some_and(|r| r.ptr_eq(rope))
        });

        let is_multiline = self.is_multiline_query();
        let found = match self.query.as_ref()? {
            SearchQuery::Literal { needle, options } => {
                options.find_prev(rope, needle, clamped_from)
            }
            SearchQuery::Regex { .. } => {
                if is_multiline {
                    self.find_prev_multiline_regex(rope, clamped_from, strict_before)
                } else {
                    self.find_prev_regex_lines(rope, clamped_from, strict_before)
                }
            }
        };
        self.active_match = found;
        self.active_rope = found.map(|_| rope.clone());
        found
    }

    fn find_next_regex_lines(&mut self, rope: &Rope, from_byte: usize) -> Option<SearchMatch> {
        let regex = self.compiled_regex.as_ref()?;
        let total = rope.line_count();
        if total == 0 {
            return None;
        }
        let start_line = rope.byte_to_line(from_byte);
        for offset in 0..=total {
            let line_idx = (start_line + offset) % total;
            let line_start = rope.line_start_byte(line_idx)?;
            let _ = rope.write_line_to(line_idx, false, &mut self.line_scratch);
            let min_local = if offset == 0 {
                from_byte
                    .saturating_sub(line_start)
                    .min(self.line_scratch.len())
            } else {
                0
            };
            let max_local = if offset == total {
                from_byte
                    .saturating_sub(line_start)
                    .min(self.line_scratch.len())
            } else {
                self.line_scratch.len()
            };
            let mut hit = None;
            regex.find_all_with_scratch(&self.line_scratch, &mut self.regex_scratch, |caps| {
                let r = caps.full_match();
                if r.start >= min_local && (offset < total || r.start < max_local) {
                    hit = Some(SearchMatch::new(line_start + r.start, line_start + r.end));
                    return false;
                }
                true
            });
            if hit.is_some() {
                return hit;
            }
        }
        None
    }

    fn find_prev_regex_lines(
        &mut self,
        rope: &Rope,
        from_byte: usize,
        strict_before: bool,
    ) -> Option<SearchMatch> {
        let regex = self.compiled_regex.as_ref()?;
        let total = rope.line_count();
        if total == 0 {
            return None;
        }
        let start_line = rope.byte_to_line(from_byte);
        for step in 0..=total {
            let line_idx = (start_line + total - (step % total)) % total;
            let line_start = rope.line_start_byte(line_idx)?;
            let _ = rope.write_line_to(line_idx, false, &mut self.line_scratch);
            let limit_local = if step == 0 {
                Some(
                    from_byte
                        .saturating_sub(line_start)
                        .min(self.line_scratch.len()),
                )
            } else {
                None
            };
            let mut last_hit = None;
            regex.find_all_with_scratch(&self.line_scratch, &mut self.regex_scratch, |caps| {
                let r = caps.full_match();
                let ok = match limit_local {
                    Some(limit) if strict_before => {
                        r.end < limit || (r.end == limit && r.start < limit)
                    }
                    Some(limit) => r.end <= limit,
                    None => true,
                };
                if ok {
                    last_hit = Some(SearchMatch::new(line_start + r.start, line_start + r.end));
                }
                true
            });
            if last_hit.is_some() {
                return last_hit;
            }
        }
        None
    }

    fn find_next_multiline_regex(&mut self, rope: &Rope, from_byte: usize) -> Option<SearchMatch> {
        let regex = self.compiled_regex.as_ref()?;
        let doc_len = rope.len_bytes();
        // Scan `[from_byte..doc_len]` first, then wrap `[0..doc_len]` once.
        for &(start_min, range_end) in &[(from_byte, doc_len), (0, doc_len)] {
            if start_min > range_end {
                continue;
            }
            let mut cursor = snap_grapheme_floor_rope(rope, start_min);
            while cursor <= range_end {
                let chunk_end = snap_grapheme_floor_rope(
                    rope,
                    cursor
                        .saturating_add(MULTILINE_REGEX_CHUNK_BYTES)
                        .min(range_end),
                );
                self.line_scratch.clear();
                if let Ok(slice) = rope.slice(cursor..chunk_end) {
                    slice.append_to(&mut self.line_scratch);
                }
                let mut hit = None;
                regex.find_all_with_scratch(&self.line_scratch, &mut self.regex_scratch, |caps| {
                    let r = caps.full_match();
                    let abs_s = cursor + r.start;
                    let abs_e = cursor + r.end;
                    if abs_s >= start_min {
                        hit = Some(SearchMatch::new(abs_s, abs_e));
                        return false;
                    }
                    true
                });
                if hit.is_some() {
                    return hit;
                }
                if chunk_end >= range_end {
                    break;
                }
                let next = chunk_end
                    .saturating_sub(MULTILINE_REGEX_OVERLAP_BYTES)
                    .max(cursor + 1);
                cursor = snap_grapheme_floor_rope(rope, next);
            }
            if from_byte == 0 {
                break;
            }
        }
        None
    }

    fn find_prev_multiline_regex(
        &mut self,
        rope: &Rope,
        from_byte: usize,
        strict_before: bool,
    ) -> Option<SearchMatch> {
        let regex = self.compiled_regex.as_ref()?;
        let doc_len = rope.len_bytes();
        // Scan `[0..=from_byte]` first, then wrap across the whole document.
        for &(limit, enforce_strict) in &[(from_byte, strict_before), (doc_len, false)] {
            let mut last_hit = None;
            let mut cursor = 0usize;
            while cursor <= limit {
                let chunk_end = snap_grapheme_floor_rope(
                    rope,
                    cursor
                        .saturating_add(MULTILINE_REGEX_CHUNK_BYTES)
                        .min(doc_len),
                );
                self.line_scratch.clear();
                if let Ok(slice) = rope.slice(cursor..chunk_end) {
                    slice.append_to(&mut self.line_scratch);
                }
                regex.find_all_with_scratch(&self.line_scratch, &mut self.regex_scratch, |caps| {
                    let r = caps.full_match();
                    let abs_s = cursor + r.start;
                    let abs_e = cursor + r.end;
                    let ok = if enforce_strict {
                        abs_e < limit || (abs_e == limit && abs_s < limit)
                    } else {
                        abs_e <= limit
                    };
                    if ok {
                        last_hit = Some(SearchMatch::new(abs_s, abs_e));
                    }
                    true
                });
                if chunk_end >= limit || chunk_end >= doc_len {
                    break;
                }
                let next = chunk_end
                    .saturating_sub(MULTILINE_REGEX_OVERLAP_BYTES)
                    .max(cursor + 1);
                cursor = snap_grapheme_floor_rope(rope, next);
            }
            if last_hit.is_some() {
                return last_hit;
            }
        }
        None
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
        let Some(active) = self.active_match else {
            return Ok(false);
        };
        // Reject stale match if the document changed since `active_match` was computed (P1-04).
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
                let start_line = doc.rope().byte_to_line(active.start);
                let end_line = doc.rope().byte_to_line(
                    active
                        .end
                        .saturating_sub(usize::from(active.end > active.start)),
                );
                let slice_base = doc.rope().line_start_byte(start_line).unwrap_or(0);
                let slice_end = doc
                    .rope()
                    .line_content_range(end_line)
                    .map_or(doc.rope().len_bytes(), |r| r.end);
                self.line_scratch.clear();
                if let Ok(slice) = doc.rope().slice(slice_base..slice_end) {
                    slice.append_to(&mut self.line_scratch);
                }
                let rel_start = active
                    .start
                    .saturating_sub(slice_base)
                    .min(self.line_scratch.len());
                let matched_caps = regex.find_at_with_scratch(
                    &self.line_scratch,
                    rel_start,
                    &mut self.regex_scratch,
                );
                let Some(caps) = matched_caps.filter(|c| {
                    let r = c.full_match();
                    slice_base + r.start == active.start && slice_base + r.end == active.end
                }) else {
                    // Never write raw `$1` replacement template if capture re-match failed!
                    self.active_match = None;
                    self.active_rope = None;
                    self.invalidate_caches();
                    return Ok(false);
                };
                caps.expand_replacement(&self.line_scratch, replacement, &mut self.replace_scratch);
                &self.replace_scratch
            }
            None => return Ok(false),
        };

        let inserted_len = text_to_insert.len();
        let edit = active.build_replace(doc.rope(), text_to_insert)?;
        doc.apply_edit(edit, time_ms)?;
        self.invalidate_caches();
        self.active_match = None;
        self.active_rope = None;
        self.find_next(doc.rope(), active.start.saturating_add(inserted_len));
        Ok(true)
    }

    /// Replaces every match across the document in one atomic [`crate::UndoHistory`] transaction
    /// (with capture-group template expansion in regex mode) without flattening the backing [`Rope`].
    pub fn replace_all(
        &mut self,
        doc: &mut EditorDocument,
        replacement: &str,
        time_ms: u64,
    ) -> Result<usize, ChangeError> {
        if !self.is_active() {
            return Ok(0);
        }
        let is_multiline = self.is_multiline_query();
        match self.query.as_ref() {
            Some(SearchQuery::Literal { needle, options }) => {
                let matches =
                    options.find_all_in_range(doc.rope(), needle, 0..doc.rope().len_bytes());
                let count = matches.len();
                if count == 0 {
                    return Ok(0);
                }
                let ranges = matches
                    .into_iter()
                    .map(|m| SelectionRange::new(m.start, m.end));
                let edit = SelectionSet::from_ranges(ranges, 0, doc.rope())
                    .build_insert_text(doc.rope(), replacement)?;
                doc.apply_edit(edit, time_ms)?;
                self.invalidate_caches();
                self.active_match = None;
                self.active_rope = None;
                Ok(count)
            }
            Some(SearchQuery::Regex { .. }) => {
                let Some(regex) = self.compiled_regex.as_ref() else {
                    return Ok(0);
                };
                let rope = doc.rope();
                let mut spans: Vec<(usize, usize, String)> = Vec::new();
                if is_multiline {
                    let doc_len = rope.len_bytes();
                    let mut cursor = 0usize;
                    while cursor <= doc_len {
                        let chunk_end = snap_grapheme_floor_rope(
                            rope,
                            cursor
                                .saturating_add(MULTILINE_REGEX_CHUNK_BYTES)
                                .min(doc_len),
                        );
                        self.line_scratch.clear();
                        if let Ok(slice) = rope.slice(cursor..chunk_end) {
                            slice.append_to(&mut self.line_scratch);
                        }
                        regex.find_all_with_scratch(
                            &self.line_scratch,
                            &mut self.regex_scratch,
                            |caps| {
                                let r = caps.full_match();
                                let abs_s = cursor + r.start;
                                let abs_e = cursor + r.end;
                                if spans.last().is_none_or(|&(ps, pe, _)| {
                                    abs_s >= pe && (abs_s > ps || abs_e > pe)
                                }) {
                                    let mut expanded = String::new();
                                    caps.expand_replacement(
                                        &self.line_scratch,
                                        replacement,
                                        &mut expanded,
                                    );
                                    spans.push((abs_s, abs_e, expanded));
                                }
                                true
                            },
                        );
                        if chunk_end >= doc_len {
                            break;
                        }
                        let next = chunk_end
                            .saturating_sub(MULTILINE_REGEX_OVERLAP_BYTES)
                            .max(cursor + 1);
                        cursor = snap_grapheme_floor_rope(rope, next);
                    }
                } else {
                    let total_lines = rope.line_count();
                    for line_idx in 0..total_lines {
                        let Some(line_start) = rope.line_start_byte(line_idx) else {
                            continue;
                        };
                        let _ = rope.write_line_to(line_idx, false, &mut self.line_scratch);
                        regex.find_all_with_scratch(
                            &self.line_scratch,
                            &mut self.regex_scratch,
                            |caps| {
                                let r = caps.full_match();
                                let mut expanded = String::new();
                                caps.expand_replacement(
                                    &self.line_scratch,
                                    replacement,
                                    &mut expanded,
                                );
                                spans.push((line_start + r.start, line_start + r.end, expanded));
                                true
                            },
                        );
                    }
                }
                let count = spans.len();
                if count == 0 {
                    return Ok(0);
                }
                let edits: Vec<TextEdit<'_>> = spans
                    .iter()
                    .map(|(from, to, text)| TextEdit::replace(*from, *to, text.as_str()))
                    .collect();
                let mut carets = Vec::with_capacity(count);
                let mut removed = 0usize;
                let mut inserted = 0usize;
                for (from, to, text) in &spans {
                    let new_end = from - removed + inserted + text.len();
                    carets.push(SelectionRange::caret(new_end));
                    removed += to - from;
                    inserted += text.len();
                }
                let changes = ChangeSet::from_edits(rope.len_bytes(), edits)?;
                let mut next_rope = rope.clone();
                let _ = next_rope.apply_change_set(&changes)?;
                let selection = SelectionSet::from_ranges(carets, count - 1, &next_rope);
                doc.apply_change_set(&changes, selection, time_ms, HistoryGroupKind::Isolated)?;
                self.invalidate_caches();
                self.active_match = None;
                self.active_rope = None;
                Ok(count)
            }
            None => Ok(0),
        }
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
