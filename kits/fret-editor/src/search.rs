//! Streaming literal search with original byte coordinates.
use crate::{
    ChangeError, ChangeSet, EditorDocument, HistoryGroupKind, MultiCursorEdit, Rope,
    SelectionRange, SelectionSet,
    rope::build_kmp_table,
    selection::{is_word_char, snap_grapheme_floor_rope},
};
use std::ops::Range;

/// Literal search policy. Insensitive search uses Unicode lowercase mappings.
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
    /// Creates a literal search policy.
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
