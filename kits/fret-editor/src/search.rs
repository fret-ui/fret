//! Streaming literal and ReDoS-proof linear NFA regex search with original byte coordinates.
//!
//! Neither [`SearchOptions`] nor [`SearchSession`] ever flattens a backing [`Rope`] into a
//! contiguous `String`; both literal KMP scanning and linear-time Thompson NFA regex matching
//! stream bounded chunks or individual logical lines.

use std::ops::Range;

use crate::{
    ChangeError, ChangeSet, EditorDocument, HistoryGroupKind, MultiCursorEdit, Rope,
    SelectionRange, SelectionSet, TextEdit,
    regex_nfa::{LinearRegex, RegexError, RegexOptions, RegexScratch},
    rope::build_kmp_table,
    selection::{is_word_char, snap_grapheme_floor_rope},
};

/// Default maximum number of document-wide matches indexed for overview rulers and counts.
pub const DEFAULT_MAX_INDEXED_MATCHES: usize = 100_000;

/// Literal or regex search policy. Case-insensitive matching uses Unicode lowercase folding.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SearchOptions {
    /// Compare original scalars.
    pub case_sensitive: bool,
    /// Exclude matches touching another word character.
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
        mut visit: impl FnMut(SearchMatch) -> bool,
    ) {
        if needle.is_empty() || range.is_empty() || range.start >= rope.len_bytes() {
            return;
        }
        let start = snap_grapheme_floor_rope(rope, range.start);
        let end = snap_grapheme_floor_rope(rope, range.end.min(rope.len_bytes()));
        if end <= start {
            return;
        }
        let needle = if self.case_sensitive {
            needle.to_owned()
        } else {
            needle.chars().flat_map(char::to_lowercase).collect()
        };
        let pat = needle.as_bytes();
        let table = build_kmp_table(pat);
        // The ring records valid cluster starts even when case conversion changes byte length.
        let mut starts = vec![None; pat.len()];
        let (mut index, mut matched, mut pos) = (0, 0, start);
        let mut before = if self.whole_word && start > 0 {
            rope.char_at(crate::selection::prev_grapheme_boundary_rope(rope, start))
        } else {
            None
        };
        let mut scratch = String::new();
        let mut lower = String::new();
        let Ok(mut chunks) = rope.chunks_in(start..end) else {
            return;
        };
        while let Some(chunk) = chunks.next() {
            scratch.push_str(chunk);
            let mut used = 0;
            while let Some(cluster) = fret_core::text::next_reveal_grapheme(&scratch[used..]) {
                if used + cluster.len() == scratch.len() && pos + cluster.len() < end {
                    // A cluster can straddle any number of leaves. Double lookahead before retrying.
                    let target = cluster.len().saturating_mul(2);
                    scratch.drain(..used);
                    used = 0;
                    for extra in chunks.by_ref() {
                        scratch.push_str(extra);
                        if scratch.len() >= target {
                            break;
                        }
                    }
                    continue;
                }
                let bytes = if self.case_sensitive {
                    cluster.as_bytes()
                } else {
                    lower.clear();
                    lower.extend(cluster.chars().flat_map(char::to_lowercase));
                    lower.as_bytes()
                };
                for (i, &byte) in bytes.iter().enumerate() {
                    starts[index] = (i == 0
                        && pos >= range.start
                        && !(self.whole_word && before.is_some_and(is_word_char)))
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
                            && let Some(from) = starts[index]
                        {
                            let to = pos + cluster.len();
                            let after = || {
                                scratch[used + cluster.len()..]
                                    .chars()
                                    .next()
                                    .or_else(|| rope.char_at(to))
                            };
                            if !(self.whole_word && after().is_some_and(is_word_char))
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
            scratch.clear();
        }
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
#[derive(Debug, Clone)]
pub struct SearchSession {
    query: Option<SearchQuery>,
    compiled_regex: Option<LinearRegex>,
    regex_error: Option<RegexError>,
    window_lines: Range<usize>,
    window_revision: u64,
    window_matches: Vec<SearchMatch>,
    active_match: Option<SearchMatch>,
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
            window_lines: 0..0,
            window_revision: 0,
            window_matches: Vec::new(),
            active_match: None,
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

    /// Pre-warms scratch and window match capacities so steady-state frame sync allocates `0 B`.
    pub fn prewarm(&mut self, line_bytes: usize, window_matches: usize) {
        if self.line_scratch.capacity() < line_bytes {
            self.line_scratch
                .reserve(line_bytes - self.line_scratch.len());
        }
        if self.window_matches.capacity() < window_matches {
            self.window_matches
                .reserve(window_matches - self.window_matches.len());
        }
    }

    /// Sets the upper bound on document-wide indexed matches stored for overview rulers.
    pub fn set_max_indexed_matches(&mut self, max_matches: usize) {
        self.max_indexed_matches = max_matches.max(1);
    }

    /// Installs a new [`SearchQuery`], compiling the linear NFA immediately for regex queries.
    ///
    /// Invalid regex patterns record [`Self::regex_error`] and return `Err` without panicking.
    pub fn set_query(&mut self, query: SearchQuery) -> Result<(), RegexError> {
        self.window_lines = 0..0;
        self.window_revision = 0;
        self.window_matches.clear();
        self.active_match = None;
        self.indexed_matches.clear();
        self.scan_cursor_line = 0;
        self.scan_revision = 0;
        self.scan_complete = false;
        self.scan_truncated = false;
        self.regex_error = None;
        self.compiled_regex = None;

        if query.is_empty() {
            self.query = None;
            self.scan_complete = true;
            return Ok(());
        }

        if let SearchQuery::Regex {
            ref pattern,
            options,
        } = query
        {
            match LinearRegex::compile(
                pattern,
                RegexOptions::new(options.case_sensitive, options.whole_word),
            ) {
                Ok(compiled) => {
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
        self.query = Some(query);
        Ok(())
    }

    /// Clears the active query and all cached matches while retaining backing capacities.
    pub fn clear(&mut self) {
        self.query = None;
        self.compiled_regex = None;
        self.regex_error = None;
        self.window_lines = 0..0;
        self.window_revision = 0;
        self.window_matches.clear();
        self.active_match = None;
        self.indexed_matches.clear();
        self.scan_cursor_line = 0;
        self.scan_revision = 0;
        self.scan_complete = true;
        self.scan_truncated = false;
    }

    /// Returns whether an active, valid query is installed.
    #[inline]
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.query.is_some() && self.regex_error.is_none()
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

    /// Currently active (focused) match highlighted with emphasis.
    #[inline]
    #[must_use]
    pub const fn active_match(&self) -> Option<SearchMatch> {
        self.active_match
    }

    /// Sets the active match explicitly (e.g. after navigating or synchronizing with selection).
    #[inline]
    pub fn set_active_match(&mut self, active: Option<SearchMatch>) {
        self.active_match = active;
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

    /// Synchronizes [`Self::window_matches`] for the bounded logical `line_range` on `rope`.
    ///
    /// Returns immediately with `0 B` allocation when `revision` and `line_range` are unchanged or
    /// no valid query is active. Never flattens `rope`.
    pub fn sync_window(&mut self, rope: &Rope, revision: u64, line_range: Range<usize>) {
        if !self.is_active() {
            if !self.window_matches.is_empty() {
                self.window_matches.clear();
            }
            self.window_lines = 0..0;
            self.window_revision = revision;
            return;
        }
        let clamped_start = line_range.start.min(rope.line_count());
        let clamped_end = line_range.end.min(rope.line_count()).max(clamped_start);
        let clamped = clamped_start..clamped_end;

        if self.window_revision == revision && self.window_lines == clamped {
            return;
        }
        self.window_lines = clamped.clone();
        self.window_revision = revision;
        self.window_matches.clear();

        if clamped.is_empty() {
            return;
        }

        match self.query.as_ref() {
            Some(SearchQuery::Literal { needle, options }) => {
                let start_byte = rope.line_start_byte(clamped.start).unwrap_or(0);
                let end_byte = if clamped.end < rope.line_count() {
                    rope.line_start_byte(clamped.end)
                        .unwrap_or_else(|| rope.len_bytes())
                } else {
                    rope.len_bytes()
                };
                options.scan(rope, needle, start_byte..end_byte, |m| {
                    if self
                        .window_matches
                        .last()
                        .is_none_or(|prev| prev.end <= m.start)
                    {
                        self.window_matches.push(m);
                    }
                    true
                });
            }
            Some(SearchQuery::Regex { .. }) => {
                if let Some(regex) = self.compiled_regex.as_ref() {
                    for line_idx in clamped {
                        let Some(line_start) = rope.line_start_byte(line_idx) else {
                            continue;
                        };
                        let _ = rope.write_line_to(line_idx, false, &mut self.line_scratch);
                        regex.find_all_with_scratch(
                            &self.line_scratch,
                            &mut self.regex_scratch,
                            |caps| {
                                let r = caps.full_match();
                                self.window_matches.push(SearchMatch::new(
                                    line_start + r.start,
                                    line_start + r.end,
                                ));
                                true
                            },
                        );
                    }
                }
            }
            None => {}
        }
    }

    /// Advances the incremental document-wide match index by at most `line_budget` logical lines,
    /// returning `true` once the entire document has been indexed (or capped).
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

        match self.query.as_ref() {
            Some(SearchQuery::Literal { needle, options }) => {
                let start_byte = rope.line_start_byte(self.scan_cursor_line).unwrap_or(0);
                let end_byte = if end_line < total_lines {
                    rope.line_start_byte(end_line)
                        .unwrap_or_else(|| rope.len_bytes())
                } else {
                    rope.len_bytes()
                };
                options.scan(rope, needle, start_byte..end_byte, |m| {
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
                });
            }
            Some(SearchQuery::Regex { .. }) => {
                if let Some(regex) = self.compiled_regex.as_ref() {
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

    /// Finds the next match at or after `from_byte` (wrapping once around EOF) without flattening
    /// `rope`, and updates [`Self::active_match`].
    pub fn find_next(&mut self, rope: &Rope, from_byte: usize) -> Option<SearchMatch> {
        if !self.is_active() {
            self.active_match = None;
            return None;
        }
        let clamped_from = rope.snap_boundary_floor(from_byte.min(rope.len_bytes()));
        let found = match self.query.as_ref()? {
            SearchQuery::Literal { needle, options } => {
                options.find_next(rope, needle, clamped_from)
            }
            SearchQuery::Regex { .. } => self.find_next_regex(rope, clamped_from),
        };
        self.active_match = found;
        found
    }

    /// Finds the previous match ending at or before `from_byte` (wrapping once around BOF) without
    /// flattening `rope`, and updates [`Self::active_match`].
    pub fn find_prev(&mut self, rope: &Rope, from_byte: usize) -> Option<SearchMatch> {
        if !self.is_active() {
            self.active_match = None;
            return None;
        }
        let clamped_from = rope.snap_boundary_floor(from_byte.min(rope.len_bytes()));
        let found = match self.query.as_ref()? {
            SearchQuery::Literal { needle, options } => {
                options.find_prev(rope, needle, clamped_from)
            }
            SearchQuery::Regex { .. } => self.find_prev_regex(rope, clamped_from),
        };
        self.active_match = found;
        found
    }

    fn find_next_regex(&mut self, rope: &Rope, from_byte: usize) -> Option<SearchMatch> {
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

    fn find_prev_regex(&mut self, rope: &Rope, from_byte: usize) -> Option<SearchMatch> {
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
            let max_end_local = if step == 0 {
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
                if max_end_local.is_none_or(|limit| r.end <= limit) {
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

    /// Replaces the currently active match (expanding `$0`, `$1`..`$9`, `${n}`, `$&`, `$$` in regex
    /// mode) as one atomic [`EditorDocument`] transaction and advances to the next match.
    pub fn replace_active(
        &mut self,
        doc: &mut EditorDocument,
        replacement: &str,
        time_ms: u64,
    ) -> Result<bool, ChangeError> {
        let Some(active) = self.active_match else {
            return Ok(false);
        };
        if active.end > doc.rope().len_bytes() {
            self.active_match = None;
            return Ok(false);
        }
        self.replace_scratch.clear();
        let text_to_insert: &str = match self.query.as_ref() {
            Some(SearchQuery::Regex { .. }) => {
                if let Some(regex) = self.compiled_regex.as_ref() {
                    let line_idx = doc.rope().byte_to_line(active.start);
                    let line_start = doc.rope().line_start_byte(line_idx).unwrap_or(0);
                    let _ = doc
                        .rope()
                        .write_line_to(line_idx, false, &mut self.line_scratch);
                    let rel_start = active
                        .start
                        .saturating_sub(line_start)
                        .min(self.line_scratch.len());
                    if let Some(caps) = regex.find_at_with_scratch(
                        &self.line_scratch,
                        rel_start,
                        &mut self.regex_scratch,
                    ) && line_start + caps.full_match().start == active.start
                        && line_start + caps.full_match().end == active.end
                    {
                        caps.expand_replacement(
                            &self.line_scratch,
                            replacement,
                            &mut self.replace_scratch,
                        );
                        &self.replace_scratch
                    } else {
                        replacement
                    }
                } else {
                    replacement
                }
            }
            _ => replacement,
        };
        let inserted_len = text_to_insert.len();
        let edit = active.build_replace(doc.rope(), text_to_insert)?;
        doc.apply_edit(edit, time_ms)?;
        self.window_revision = 0;
        self.scan_revision = 0;
        self.find_next(doc.rope(), active.start.saturating_add(inserted_len));
        Ok(true)
    }

    /// Replaces every match across the document in one atomic [`crate::UndoHistory`] transaction (with
    /// capture-group template expansion in regex mode) without flattening the backing [`Rope`].
    pub fn replace_all(
        &mut self,
        doc: &mut EditorDocument,
        replacement: &str,
        time_ms: u64,
    ) -> Result<usize, ChangeError> {
        if !self.is_active() {
            return Ok(0);
        }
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
                self.window_revision = 0;
                self.scan_revision = 0;
                self.active_match = None;
                Ok(count)
            }
            Some(SearchQuery::Regex { .. }) => {
                let Some(regex) = self.compiled_regex.as_ref() else {
                    return Ok(0);
                };
                let rope = doc.rope();
                let total_lines = rope.line_count();
                let mut spans: Vec<(usize, usize, String)> = Vec::new();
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
                            caps.expand_replacement(&self.line_scratch, replacement, &mut expanded);
                            spans.push((line_start + r.start, line_start + r.end, expanded));
                            true
                        },
                    );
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
                self.window_revision = 0;
                self.scan_revision = 0;
                self.active_match = None;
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
