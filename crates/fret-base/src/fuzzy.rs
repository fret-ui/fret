use std::{ops::Range, sync::Arc};

use smallvec::SmallVec;
use smol_str::SmolStr;
use unicode_segmentation::UnicodeSegmentation;

/// An ordered subsequence or multi-term match in the original text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FuzzyMatch {
    score: i64,
    byte_ranges: Vec<Range<usize>>,
    grapheme_ranges: Vec<Range<usize>>,
}

/// Pluggable matcher for [`crate::Collection`] and command palette search.
///
/// Hosts that require dictionary tokenization, Pinyin initials, Hangul Choseong,
/// or custom typo-tolerant scoring can register an implementation through
/// [`crate::BaseRuntime::set_command_matcher`] without adding language-specific
/// dictionary payloads to the core crate.
pub trait CommandMatcher: Send + Sync {
    /// Evaluates whether `label` or any of its search `aliases` matches `query`.
    ///
    /// Highlight ranges in the returned [`FuzzyMatch`] must index valid UTF-8
    /// byte and grapheme boundaries inside `label` (or remain empty when a match
    /// comes exclusively from `aliases`).
    fn match_command(&self, label: &str, aliases: &[SmolStr], query: &str) -> Option<FuzzyMatch>;
}

/// Default zero-dictionary Unicode matcher used when no custom [`CommandMatcher`]
/// is installed.
///
/// Supports case-insensitive and fullwidth-folded grapheme matching, CJK/Latin
/// script-boundary word-start bonuses, consecutive-character streaks, and
/// order-independent whitespace-delimited multi-term queries across both labels
/// and keyword aliases.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultCommandMatcher;

impl CommandMatcher for DefaultCommandMatcher {
    fn match_command(&self, label: &str, aliases: &[SmolStr], query: &str) -> Option<FuzzyMatch> {
        fuzzy_match_aliases(label, query, aliases)
    }
}

#[derive(Clone, Default)]
pub(crate) struct CommandMatcherSlot(Option<Arc<dyn CommandMatcher>>);

impl std::fmt::Debug for CommandMatcherSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommandMatcherSlot")
            .field("custom", &self.0.is_some())
            .finish()
    }
}

impl CommandMatcherSlot {
    pub(crate) fn set(&mut self, matcher: Option<Arc<dyn CommandMatcher>>) {
        self.0 = matcher;
    }

    pub(crate) fn match_command(
        &self,
        label: &str,
        aliases: &[SmolStr],
        query: &str,
    ) -> Option<FuzzyMatch> {
        match &self.0 {
            Some(matcher) => sanitize_match(label, matcher.match_command(label, aliases, query)?),
            None => DefaultCommandMatcher.match_command(label, aliases, query),
        }
    }
}

fn sanitize_match(label: &str, mut matched: FuzzyMatch) -> Option<FuzzyMatch> {
    let len = label.len();
    matched.byte_ranges.retain(|range| {
        range.start < range.end
            && range.end <= len
            && label.is_char_boundary(range.start)
            && label.is_char_boundary(range.end)
    });
    merge_ranges(&mut matched.byte_ranges);
    merge_ranges(&mut matched.grapheme_ranges);
    Some(matched)
}

const MAX_DP_CELLS: usize = 16_384;
const GAP: i64 = 32;
const CONSECUTIVE_BONUS: i64 = 24;

/// Matches query graphemes against whole graphemes in `text`.
///
/// Comparison uses Unicode lowercase with fullwidth ASCII folding and preserves
/// accents. Whitespace-separated queries (including CJK fullwidth space U+3000)
/// match each term independently so reversed multi-word queries such as
/// `"png 导出"` or `"theme dark"` still match and highlight every matched span.
/// Short single-term inputs prefer contiguous runs, prefixes, and script or word
/// starts. Large inputs use the first ordered subsequence. An empty query
/// matches with score zero and no ranges.
pub fn fuzzy_match(text: &str, query: &str) -> Option<FuzzyMatch> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(FuzzyMatch::default());
    }
    let terms: SmallVec<[&str; 4]> = split_terms(trimmed);
    if terms.len() <= 1 {
        return fuzzy_match_single(text, terms.first().copied().unwrap_or(trimmed));
    }
    let mut combined = FuzzyMatch::default();
    let mut previous_start: Option<usize> = None;
    for term in terms {
        let piece = fuzzy_match_single(text, term)?;
        if let Some(first) = piece.byte_ranges.first() {
            if previous_start.is_some_and(|prior| first.start >= prior) {
                combined.score += 12;
            }
            previous_start = Some(first.start);
        }
        combined.score += piece.score;
        combined.byte_ranges.extend(piece.byte_ranges);
        combined.grapheme_ranges.extend(piece.grapheme_ranges);
    }
    merge_ranges(&mut combined.byte_ranges);
    merge_ranges(&mut combined.grapheme_ranges);
    Some(combined)
}

fn fuzzy_match_single(text: &str, query: &str) -> Option<FuzzyMatch> {
    if query.is_empty() {
        return Some(FuzzyMatch::default());
    }
    let query_len = query.graphemes(true).count();
    let text_len = text.graphemes(true).count();
    if query_len > text_len {
        return None;
    }
    if text_len > MAX_DP_CELLS / query_len {
        let mut result = FuzzyMatch::default();
        let mut previous = None;
        let matched = match_subsequence(text, query, |index, byte, glyph| {
            result.score += match previous {
                Some(prior) if prior + 1 == index => CONSECUTIVE_BONUS,
                Some(prior) => -GAP * narrow(index - prior - 1),
                None if index == 0 => 16,
                None => -narrow(index).min(8),
            };
            previous = Some(index);
            result.push_span(index, byte, glyph);
        });
        result.score += length_score(text_len, query_len);
        return matched.then_some(result);
    }
    let query: Vec<_> = query.graphemes(true).collect();
    let text: Vec<_> = text.grapheme_indices(true).collect();
    let mut previous = vec![None; text.len()];
    let mut scores = previous.clone();
    let mut backtrack = Vec::with_capacity(query.len().saturating_sub(1));
    for (query_index, needle) in query.iter().enumerate() {
        let mut best_gap = None;
        let mut parents = Vec::new();
        if query_index > 0 {
            parents.resize(text.len(), 0);
        }
        for (index, &(_, glyph)) in text.iter().enumerate() {
            // Update the best gapped predecessor strictly before `index - 1`.
            if index >= 2
                && let Some(score) = previous[index - 2]
            {
                let weighted = score + GAP * narrow(index - 2);
                if best_gap.is_none_or(|(best, _)| weighted > best) {
                    best_gap = Some((weighted, index - 2));
                }
            }
            scores[index] = if !grapheme_eq(glyph, needle) {
                None
            } else if query_index == 0 {
                Some(start_score(&text, index))
            } else {
                let contiguous = index
                    .checked_sub(1)
                    .and_then(|prior| previous[prior].map(|s| (s + CONSECUTIVE_BONUS, prior)));
                let gapped =
                    best_gap.map(|(weighted, prior)| (weighted - GAP * narrow(index - 1), prior));
                match (contiguous, gapped) {
                    (Some((cs, cp)), Some((gs, gp))) => {
                        if cs >= gs {
                            parents[index] = cp;
                            Some(cs)
                        } else {
                            parents[index] = gp;
                            Some(gs)
                        }
                    }
                    (Some((cs, cp)), None) => {
                        parents[index] = cp;
                        Some(cs)
                    }
                    (None, Some((gs, gp))) => {
                        parents[index] = gp;
                        Some(gs)
                    }
                    (None, None) => None,
                }
            };
        }
        if query_index > 0 {
            backtrack.push(parents);
        }
        if scores.iter().all(Option::is_none) {
            return None;
        }
        std::mem::swap(&mut previous, &mut scores);
    }
    let (mut end, score) = previous
        .into_iter()
        .enumerate()
        .filter_map(|(index, score)| Some((index, score?)))
        .max_by_key(|&(index, score)| (score, std::cmp::Reverse(index)))?;
    let mut indices = Vec::with_capacity(query.len());
    indices.push(end);
    for parents in backtrack.iter().rev() {
        end = parents[end];
        indices.push(end);
    }
    let mut result = FuzzyMatch {
        score: score + length_score(text_len, query_len),
        ..Default::default()
    };
    for index in indices.into_iter().rev() {
        let (byte, cluster) = text[index];
        result.push_span(index, byte, cluster);
    }
    Some(result)
}

impl FuzzyMatch {
    /// Builds highlights from sorted, non-overlapping grapheme ranges in `label`.
    /// Merges adjacent ranges and rejects empty, out-of-order or out-of-bounds spans.
    pub fn from_grapheme_ranges(
        label: &str,
        score: i64,
        ranges: impl IntoIterator<Item = Range<usize>>,
    ) -> Option<Self> {
        let mut result = Self {
            score,
            ..Self::default()
        };
        let mut clusters = label.grapheme_indices(true).enumerate().peekable();
        for range in ranges {
            if range.is_empty() || clusters.peek()?.0 > range.start {
                return None;
            }
            while clusters.peek()?.0 < range.start {
                clusters.next();
            }
            for _ in range {
                let (index, (byte, cluster)) = clusters.next()?;
                result.push_span(index, byte, cluster);
            }
        }
        Some(result)
    }

    /// Higher scores prefer exact/contiguous runs, prefixes, and word starts.
    pub fn score(&self) -> i64 {
        self.score
    }

    /// Merged, sorted, half-open UTF-8 byte ranges, aligned to grapheme boundaries.
    pub fn byte_ranges(&self) -> &[Range<usize>] {
        &self.byte_ranges
    }

    /// The same ranges in zero-based extended grapheme cluster indices.
    pub fn grapheme_ranges(&self) -> &[Range<usize>] {
        &self.grapheme_ranges
    }

    fn push_span(&mut self, index: usize, byte: usize, cluster: &str) {
        let next_byte = byte + cluster.len();
        if let Some(range) = self.grapheme_ranges.last_mut()
            && range.end == index
        {
            range.end = index + 1;
            if let Some(bytes) = self.byte_ranges.last_mut() {
                bytes.end = next_byte;
            }
        } else {
            self.grapheme_ranges.push(index..index + 1);
            self.byte_ranges.push(byte..next_byte);
        }
    }
}

#[cfg(test)]
pub(crate) fn fuzzy_is_match(text: &str, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    split_terms(trimmed)
        .into_iter()
        .all(|term| match_subsequence(text, term, |_, _, _| {}))
}

fn match_subsequence(text: &str, query: &str, mut matched: impl FnMut(usize, usize, &str)) -> bool {
    let mut text = text.grapheme_indices(true).enumerate();
    query.graphemes(true).all(|needle| {
        let Some((index, (byte, glyph))) = text.find(|&(_, (_, glyph))| grapheme_eq(glyph, needle))
        else {
            return false;
        };
        matched(index, byte, glyph);
        true
    })
}

pub(crate) fn fuzzy_match_aliases(
    text: &str,
    query: &str,
    aliases: &[SmolStr],
) -> Option<FuzzyMatch> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(FuzzyMatch::default());
    }
    let label = fuzzy_match(text, trimmed);
    let alias = aliases
        .iter()
        .filter_map(|alias| fuzzy_match(alias, trimmed))
        .map(|matched| matched.score - 8)
        .max();
    let best_single = match (label, alias) {
        (Some(label), alias) if alias.is_none_or(|score| label.score >= score) => Some(label),
        (_, Some(score)) => Some(FuzzyMatch {
            score,
            ..Default::default()
        }),
        (label, None) => label,
    };
    if best_single.is_some() || aliases.is_empty() {
        return best_single;
    }
    // Cross-field multi-term match: every whitespace term matches either the label
    // (preserving label highlights) or at least one alias/keyword.
    let terms = split_terms(trimmed);
    if terms.len() <= 1 {
        return None;
    }
    let mut combined = FuzzyMatch::default();
    for term in terms {
        if let Some(piece) = fuzzy_match_single(text, term) {
            combined.score += piece.score;
            combined.byte_ranges.extend(piece.byte_ranges);
            combined.grapheme_ranges.extend(piece.grapheme_ranges);
        } else {
            let score = aliases
                .iter()
                .filter_map(|alias| fuzzy_match_single(alias, term))
                .map(|matched| matched.score - 6)
                .max()?;
            combined.score += score;
        }
    }
    merge_ranges(&mut combined.byte_ranges);
    merge_ranges(&mut combined.grapheme_ranges);
    Some(combined)
}

fn split_terms(query: &str) -> SmallVec<[&str; 4]> {
    query
        .split(|c: char| c.is_whitespace())
        .filter(|term| !term.is_empty())
        .collect()
}

fn merge_ranges(ranges: &mut Vec<Range<usize>>) {
    if ranges.len() <= 1 {
        return;
    }
    ranges.sort_unstable_by_key(|range| (range.start, range.end));
    let mut write = 0;
    for read in 1..ranges.len() {
        if ranges[read].start <= ranges[write].end {
            ranges[write].end = ranges[write].end.max(ranges[read].end);
        } else {
            write += 1;
            ranges[write] = ranges[read].clone();
        }
    }
    ranges.truncate(write + 1);
}

fn start_score(text: &[(usize, &str)], index: usize) -> i64 {
    if index == 0 {
        return 16;
    }
    let start = text[index].1.chars().next();
    let previous = text[index - 1].1.chars().next();
    let word_start = previous.is_some_and(|prev| {
        !prev.is_alphanumeric()
            || prev.is_lowercase() && start.is_some_and(char::is_uppercase)
            || start.is_some_and(|curr| is_script_boundary(prev, curr))
    });
    i64::from(word_start) * 8 - narrow(index).min(8)
}

fn is_script_boundary(prev: char, curr: char) -> bool {
    let prev_cjk = is_cjk(prev);
    let curr_cjk = is_cjk(curr);
    if prev_cjk != curr_cjk {
        return true;
    }
    prev.is_ascii_digit() != curr.is_ascii_digit()
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF // Hiragana & Katakana
            | 0x3400..=0x4DBF // CJK Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0x20000..=0x2CEAF // CJK Extensions B..E
    )
}

fn fold_char(c: char) -> char {
    match c as u32 {
        0x3000 => ' ',
        0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        _ => c,
    }
}

fn grapheme_eq(left: &str, right: &str) -> bool {
    left == right
        || left
            .chars()
            .map(fold_char)
            .flat_map(char::to_lowercase)
            .eq(right.chars().map(fold_char).flat_map(char::to_lowercase))
}

fn narrow(value: usize) -> i64 {
    value.min(i32::MAX as usize) as i64
}

fn length_score(text: usize, query: usize) -> i64 {
    narrow(query) * 16 - narrow(text - query).min(16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_highlights_merge_whole_clusters_and_reject_invalid_spans() {
        let label = "a\u{301}👩‍💻ab";
        let hit = FuzzyMatch::from_grapheme_ranges(label, 42, [0..1, 1..2, 3..4]).unwrap();
        assert_eq!(hit.score(), 42);
        assert_eq!(hit.grapheme_ranges(), [0..2, 3..4]);
        let highlights: Vec<_> = hit
            .byte_ranges()
            .iter()
            .map(|r| &label[r.clone()])
            .collect();
        assert_eq!(highlights, ["a\u{301}👩‍💻", "b"]);
        for invalid in [[0..1, 1..1], [0..2, 1..3], [2..3, 0..1], [0..1, 3..5]] {
            assert!(FuzzyMatch::from_grapheme_ranges(label, 42, invalid).is_none());
        }
    }

    #[test]
    fn multi_term_cjk_and_fullwidth_match_out_of_order_with_highlights() {
        let label = "导出透明背景 PNG";
        let forward = fuzzy_match(label, "导出 png").expect("forward multi-term");
        let reversed = fuzzy_match(label, "png　导出").expect("reversed fullwidth space");
        assert!(forward.score > reversed.score);
        assert_eq!(forward.byte_ranges, reversed.byte_ranges);
        assert_eq!(
            forward
                .byte_ranges
                .iter()
                .map(|r| &label[r.clone()])
                .collect::<Vec<_>>(),
            vec!["导出", "PNG"]
        );

        let fullwidth = fuzzy_match(label, "ＰＮＧ").expect("fullwidth ASCII");
        assert_eq!(&label[fullwidth.byte_ranges[0].clone()], "PNG");
        assert!(fuzzy_is_match(label, "png 透明"));
    }

    #[test]
    fn contiguous_and_script_boundary_matches_outrank_scattered_ones() {
        let contiguous = fuzzy_match("导出透明背景", "导出").unwrap();
        let scattered = fuzzy_match("导向检查输出", "导出").unwrap();
        assert!(
            contiguous.score > scattered.score,
            "contiguous={} vs scattered={}",
            contiguous.score,
            scattered.score
        );

        let cjk_boundary = fuzzy_match("导出PNG", "png").unwrap();
        let mid_word = fuzzy_match("xxpng", "png").unwrap();
        assert!(
            cjk_boundary.score > mid_word.score,
            "boundary={} vs mid={}",
            cjk_boundary.score,
            mid_word.score
        );
    }

    #[test]
    fn cross_field_multi_term_matches_label_and_keywords_together() {
        let aliases = [SmolStr::new_static("dark"), SmolStr::new_static("theme")];
        let matched = fuzzy_match_aliases("切换深色主题", "dark 主题", &aliases)
            .expect("cross-field label + keyword match");
        assert_eq!(
            matched
                .byte_ranges
                .iter()
                .map(|r| &"切换深色主题"[r.clone()])
                .collect::<Vec<_>>(),
            vec!["主题"]
        );
    }

    #[test]
    fn custom_command_matcher_supports_host_pinyin_initials() {
        struct PinyinStub;
        impl CommandMatcher for PinyinStub {
            fn match_command(
                &self,
                label: &str,
                aliases: &[SmolStr],
                query: &str,
            ) -> Option<FuzzyMatch> {
                if label == "偏好设置" && query.eq_ignore_ascii_case("phsz") {
                    return Some(FuzzyMatch {
                        score: 999,
                        byte_ranges: std::iter::once(0..label.len()).collect(),
                        grapheme_ranges: std::iter::once(0..4).collect(),
                    });
                }
                DefaultCommandMatcher.match_command(label, aliases, query)
            }
        }
        let mut slot = CommandMatcherSlot::default();
        slot.set(Some(Arc::new(PinyinStub)));
        let hit = slot
            .match_command("偏好设置", &[], "phsz")
            .expect("custom matcher hit");
        assert_eq!(hit.score, 999);
        assert_eq!(hit.byte_ranges.len(), 1);
        assert_eq!(hit.byte_ranges[0], 0.."偏好设置".len());
    }
}
