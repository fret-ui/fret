//! Focus-neutral IDE models. Ranges and highlights use UTF-8 byte offsets.
use crate::{ChangeDesc, InlayVisual, MapAssoc, SelectionRange, SelectionSet};
use fret_render::Rect;
use std::ops::Range;

/// Icon category supplied by a completion provider.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum CompletionKind {
    /// Plain text.
    #[default]
    Text,
    /// Call target.
    Function,
    /// Receiver method.
    Method,
    /// Field or property.
    Field,
    /// Local or global binding.
    Variable,
    /// Named type.
    Type,
    /// Language keyword.
    Keyword,
    /// Code template.
    Snippet,
    /// Module or namespace.
    Module,
}

/// Editable range relative to the expanded insertion. Equal indices are edited together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SnippetTabstop {
    /// Positive indices are visited in ascending order, zero exits.
    pub index: usize,
    /// Byte range in the plain insertion text.
    pub range: Range<usize>,
}

impl SnippetTabstop {
    /// Defines an explicit placeholder in expanded text.
    pub fn new(index: usize, range: Range<usize>) -> Self {
        Self { index, range }
    }
}

/// Completion provider result, independent of menu selection and filtering.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CompletionItem {
    /// Visible menu label.
    pub label: String,
    /// Icon category.
    pub kind: CompletionKind,
    /// Short type or signature.
    pub detail: String,
    /// Side-panel documentation.
    pub documentation: String,
    /// Expanded insertion. Empty ordinary items fall back to the label.
    pub insert_text: String,
    /// Optional alternative lookup key. Empty uses the label.
    pub filter_text: String,
    /// Explicit stops in the expanded insertion.
    pub snippet_tabstops: Vec<SnippetTabstop>,
}

impl CompletionItem {
    /// Creates a plain completion.
    pub fn new(label: impl Into<String>, kind: CompletionKind) -> Self {
        Self {
            label: label.into(),
            kind,
            ..Self::default()
        }
    }

    /// Expands $1, ${1:default} and $0. Repeated indices inherit their first default.
    pub fn snippet(label: impl Into<String>, template: &str) -> Self {
        let mut item = Self::new(label, CompletionKind::Snippet);
        let mut rest = template;
        let mut defaults = std::collections::BTreeMap::new();
        let mut segments = Vec::new();
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix(r"\$") {
                segments.push((None, "$"));
                rest = after;
            } else if let Some((index, default, after)) = placeholder(rest) {
                if let Some(text) = default {
                    defaults.entry(index).or_insert(text);
                }
                segments.push((Some(index), ""));
                rest = after;
            } else {
                let end = rest
                    .char_indices()
                    .skip(1)
                    .find(|(_, c)| matches!(c, '$' | '\\'))
                    .map_or(rest.len(), |(i, _)| i);
                segments.push((None, &rest[..end]));
                rest = &rest[end..];
            }
        }
        for (index, literal) in segments {
            if let Some(index) = index {
                let start = item.insert_text.len();
                item.insert_text
                    .push_str(defaults.get(&index).map_or("", String::as_str));
                item.snippet_tabstops
                    .push(SnippetTabstop::new(index, start..item.insert_text.len()));
            } else {
                item.insert_text.push_str(literal);
            }
        }
        item
    }
    pub(crate) fn insertion(&self) -> &str {
        if self.insert_text.is_empty() && self.snippet_tabstops.is_empty() {
            &self.label
        } else {
            &self.insert_text
        }
    }
}

fn placeholder(input: &str) -> Option<(usize, Option<String>, &str)> {
    let tail = input.strip_prefix('$')?;
    let digits = tail.strip_prefix('{').unwrap_or(tail);
    let end = digits.bytes().take_while(u8::is_ascii_digit).count();
    let index = digits[..end].parse().ok()?;
    let rest = &digits[end..];
    if tail.starts_with('{') {
        if let Some(after) = rest.strip_prefix('}') {
            return Some((index, None, after));
        }
        let body = rest.strip_prefix(':')?;
        let mut decoded = String::new();
        let mut chars = body.char_indices().peekable();
        while let Some((byte, c)) = chars.next() {
            match c {
                '}' => return Some((index, Some(decoded), &body[byte + 1..])),
                '\\' => {
                    if let Some((_, escaped)) =
                        chars.next_if(|(_, ch)| matches!(ch, '}' | '$' | '\\'))
                    {
                        decoded.push(escaped);
                    } else {
                        decoded.push(c);
                    }
                }
                _ => decoded.push(c),
            }
        }
        None
    } else {
        Some((index, None, rest))
    }
}
/// One ranked candidate. Highlights always index the visible label, even for aliases.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CompletionMatch {
    /// Original provider index.
    pub item_index: usize,
    /// Higher scores sort first.
    pub score: i64,
    /// UTF-8 starts of matching scalars in the label.
    pub highlights: Vec<usize>,
}

/// Scores a case-insensitive subsequence and returns UTF-8 highlight offsets.
/// Each step compares the best gapped and adjacent predecessors at each position.
pub fn fuzzy_match(query: &str, label: &str) -> Option<(i64, Vec<usize>)> {
    if query.is_empty() {
        return Some((0, Vec::new()));
    }
    // Avoid a quadratic traceback table for unusually long provider strings. Prefix
    // matches have a known optimal contiguous alignment and need no table at all.
    let m = query.chars().count();
    let n = label.chars().count();
    if m > n {
        return None;
    }
    let same_case = label.starts_with(query);
    if same_case
        || query
            .chars()
            .zip(label.chars())
            .all(|(q, c)| q.to_lowercase().eq(c.to_lowercase()))
    {
        let tier = 1 + i64::from(same_case) + 2 * i64::from(m == n);
        return Some((
            (tier << 40) - n as i64,
            label.char_indices().take(m).map(|(i, _)| i).collect(),
        ));
    }
    if n.saturating_mul(m) > 262_144 {
        let mut candidates = label.char_indices();
        let mut offsets = Vec::with_capacity(m);
        for needle in query.chars() {
            let (i, _) = candidates
                .find(|&(_, c)| c == needle || c.to_lowercase().eq(needle.to_lowercase()))?;
            offsets.push(i);
        }
        return Some((-(n as i64), offsets));
    }
    let chars: Vec<_> = label.char_indices().collect();
    let mut previous = vec![None; n];
    let mut next = vec![None; n];
    let mut parents = Vec::with_capacity(m * n);
    for (row, needle) in query.chars().enumerate() {
        let mut best = None;
        let mut found = false;
        for (i, &(_, ch)) in chars.iter().enumerate() {
            if i > 0
                && let Some(score) = previous[i - 1]
            {
                best = best.max(Some((score, i - 1)));
            }
            next[i] = None;
            let mut parent = 0;
            if ch == needle || ch.to_lowercase().eq(needle.to_lowercase()) {
                let adjacent = i
                    .checked_sub(1)
                    .and_then(|j| previous[j].map(|v| (v + 12, j)));
                let prior = if row == 0 {
                    Some((0, 0))
                } else {
                    best.max(adjacent)
                };
                if let Some((score, pred)) = prior {
                    let boundary = i == 0
                        || !chars[i - 1].1.is_alphanumeric()
                        || (ch.is_uppercase() && chars[i - 1].1.is_lowercase());
                    next[i] = Some(
                        score
                            + 10 * i64::from(boundary)
                            + 3 * i64::from(ch == needle)
                            + 20 * i64::from(row == 0 && i == 0),
                    );
                    parent = pred;
                    found = true;
                }
            }
            parents.push(parent);
        }
        if !found {
            return None;
        }
        std::mem::swap(&mut previous, &mut next);
    }
    let (mut score, mut pos) = previous
        .into_iter()
        .enumerate()
        .filter_map(|(i, v)| v.map(|s| (s, i)))
        .max_by_key(|&(s, i)| (s, std::cmp::Reverse(i)))?;
    let mut offsets = Vec::new();
    for row in parents.chunks_exact(n).rev() {
        offsets.push(chars[pos].0);
        pos = row[pos];
    }
    offsets.reverse();
    score -= n as i64;
    Some((score, offsets))
}

/// Keys routed to IDE interactions before ordinary editing commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdeKey {
    /// Previous candidate.
    Up,
    /// Next candidate.
    Down,
    /// Previous page.
    PageUp,
    /// Next page.
    PageDown,
    /// Commit, jump to the next stop, or accept inline text.
    Tab,
    /// Commit the selected completion.
    Enter,
    /// Dismiss the top interaction.
    Escape,
    /// Accept the next inline word.
    CtrlRight,
}

/// Filtered provider list and keyboard selection. Ranking ties preserve provider order.
#[derive(Debug, Clone, Default)]
pub struct CompletionSession {
    items: Vec<CompletionItem>,
    matches: Vec<CompletionMatch>,
    query: String,
    selected: usize,
}

impl CompletionSession {
    /// Starts a session with the prefix currently being replaced.
    pub fn new(items: Vec<CompletionItem>, query: &str) -> Self {
        let mut session = Self {
            items,
            ..Self::default()
        };
        session.filter(query);
        session
    }
    /// Re-ranks all candidates, resetting keyboard selection.
    pub fn filter(&mut self, query: &str) {
        self.query.clear();
        self.query.push_str(query);
        self.matches.clear();
        self.selected = 0;
        for (item_index, item) in self.items.iter().enumerate() {
            let key = if item.filter_text.is_empty() {
                &item.label
            } else {
                &item.filter_text
            };
            if let Some((score, mut highlights)) = fuzzy_match(query, key) {
                if key != &item.label {
                    highlights = fuzzy_match(query, &item.label).map_or_else(Vec::new, |m| m.1);
                }
                self.matches.push(CompletionMatch {
                    item_index,
                    score,
                    highlights,
                });
            }
        }
        self.matches.sort_by_key(|m| std::cmp::Reverse(m.score));
    }
    /// Current replacement prefix.
    pub fn query(&self) -> &str {
        &self.query
    }
    /// Ranked rows.
    pub fn matches(&self) -> &[CompletionMatch] {
        &self.matches
    }
    /// Candidate at a ranked row.
    pub fn item(&self, row: usize) -> Option<&CompletionItem> {
        self.items.get(self.matches.get(row)?.item_index)
    }
    /// Current ranked row.
    pub fn selected_index(&self) -> usize {
        self.selected
    }
    /// Currently highlighted candidate, if any.
    pub fn selected(&self) -> Option<&CompletionItem> {
        self.item(self.selected)
    }
    pub(crate) fn select_row(&mut self, row: usize) -> bool {
        if row >= self.matches.len() {
            return false;
        }
        self.selected = row;
        true
    }
    /// Moves within the visible list, clamping at either end.
    pub fn navigate(&mut self, key: IdeKey, page_size: usize) -> bool {
        let step = match key {
            IdeKey::Up | IdeKey::Down => 1,
            IdeKey::PageUp | IdeKey::PageDown => page_size.max(1),
            _ => return false,
        };
        if self.matches.is_empty() {
            return false;
        }
        self.selected = if matches!(key, IdeKey::Up | IdeKey::PageUp) {
            self.selected.saturating_sub(step)
        } else {
            self.selected
                .saturating_add(step)
                .min(self.matches.len() - 1)
        };
        true
    }
}
/// Provider-defined action attached to a diagnostic.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct QuickFix {
    /// Menu label.
    pub title: String,
    /// Opaque host action ID.
    pub command: u64,
}

/// Signature documentation for the current call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SignatureHelp {
    /// Display signature.
    pub label: String,
    /// Highlight range in the label.
    pub active_parameter: Option<Range<usize>>,
    /// Parameter or function documentation.
    pub documentation: String,
}

/// Provider content for the current hover target.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct HoverCard {
    /// Symbol or type name.
    pub title: String,
    /// Detailed documentation.
    pub documentation: String,
}

/// Borrowed native portal content in surface coordinates.
#[derive(Clone)]
pub struct OverlaySnapshot<'a, T: ?Sized> {
    pub(crate) anchor: Rect,
    pub(crate) content: &'a T,
    pub(crate) token: Option<Range<usize>>,
}
impl<T: ?Sized> std::fmt::Debug for OverlaySnapshot<'_, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverlaySnapshot")
            .field("anchor", &self.anchor)
            .field("token", &self.token)
            .finish_non_exhaustive()
    }
}
impl<'a, T: ?Sized> OverlaySnapshot<'a, T> {
    /// Live anchor for positioning the portal.
    pub fn anchor(&self) -> Rect {
        self.anchor
    }
    /// Borrowed provider content.
    pub fn content(&self) -> &'a T {
        self.content
    }
    /// Document bytes for a hovered token, absent for caret overlays.
    pub fn token(&self) -> Option<Range<usize>> {
        self.token.clone()
    }
}

/// Semantic role of an inline pill.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum InlayHintKind {
    /// Inferred type.
    #[default]
    Type,
    /// Parameter name before an argument.
    Parameter,
}

/// A zero-document-width inline pill with an optional host action.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct InlayHint {
    /// Absolute document anchor.
    pub anchor: usize,
    /// Semantic role.
    pub kind: InlayHintKind,
    /// Label, ink and pill styling.
    pub visual: InlayVisual,
    /// Host-defined click payload.
    pub payload: Option<u64>,
    /// Follow the active editor theme for fill and ink, preserving custom borders and radius.
    pub themed: bool,
}
impl InlayHint {
    /// Creates a non-interactive hint.
    pub fn new(anchor: usize, kind: InlayHintKind, visual: InlayVisual) -> Self {
        Self {
            anchor,
            kind,
            visual,
            payload: None,
            themed: false,
        }
    }
    /// Creates a pill whose colors follow the editor theme, including live theme changes.
    pub fn themed(
        anchor: usize,
        kind: InlayHintKind,
        label: impl Into<std::sync::Arc<str>>,
    ) -> Self {
        Self {
            anchor,
            kind,
            visual: InlayVisual::default().with(|v| v.label = label.into()),
            themed: true,
            ..Self::default()
        }
    }
    pub(crate) fn ink(&self, theme: crate::EditorTheme) -> fret_render::Color {
        if self.themed {
            theme.inlay_ink
        } else {
            self.visual.ink
        }
    }
    /// Attaches a host-defined click action.
    pub fn with_payload(mut self, id: u64) -> Self {
        self.payload = Some(id);
        self
    }
}

#[derive(Debug, Default)]
pub(crate) struct SnippetSession {
    stops: Vec<(SnippetTabstop, bool)>,
    // Only the selection created by a positive tab stop participates in linked IME edits.
    linked: Option<SelectionSet>,
}
impl SnippetSession {
    pub fn add(&mut self, item: &CompletionItem, start: usize, primary: bool) {
        let mut exit = false;
        for stop in &item.snippet_tabstops {
            if item.insertion().get(stop.range.clone()).is_none() {
                continue;
            }
            exit |= stop.index == 0;
            self.stops.push((
                SnippetTabstop::new(stop.index, start + stop.range.start..start + stop.range.end),
                primary,
            ));
        }
        if !exit {
            let end = start + item.insertion().len();
            self.stops.push((SnippetTabstop::new(0, end..end), primary));
        }
    }
    pub fn active(&self) -> bool {
        !self.stops.is_empty()
    }
    pub fn advance(&mut self, rope: &crate::Rope) -> Option<SelectionSet> {
        let index = self
            .stops
            .iter()
            .map(|(s, _)| s.index)
            .min_by_key(|&i| (i == 0, i))?;
        let mut selected = Vec::new();
        self.stops.retain(|(s, primary)| {
            if s.index != index {
                return true;
            }
            selected.push((SelectionRange::new(s.range.start, s.range.end), *primary));
            false
        });
        let selection = crate::tagged_selection(rope, selected);
        self.linked = (index != 0 && !selection.is_single()).then(|| selection.clone());
        Some(selection)
    }
    pub fn linked(&self, selection: &SelectionSet) -> bool {
        self.linked.as_ref() == Some(selection)
    }
    pub fn can_map_parallel(&self, before: &SelectionSet) -> bool {
        self.active() && self.linked.as_ref().is_none_or(|linked| linked == before)
    }
    pub fn detach_mirrors(&mut self) {
        self.linked = None;
    }
    pub fn map_boundaries(&mut self, map: impl Fn(usize) -> usize, after: &SelectionSet) {
        for (stop, _) in &mut self.stops {
            stop.range = map(stop.range.start)..map(stop.range.end);
        }
        if self.linked.is_some() {
            self.linked = Some(after.clone());
        }
    }
    pub fn map(&mut self, desc: &ChangeDesc) {
        self.linked = None;
        for (s, _) in &mut self.stops {
            let start = desc.map_pos(s.range.start, MapAssoc::After);
            let end = desc.map_pos(s.range.end, MapAssoc::Before);
            if !s.range.is_empty() && end <= start {
                *self = Self::default();
                return;
            }
            s.range = start..end.max(start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranking_rewards_prefix_boundaries_and_best_run() {
        let score = |label| fuzzy_match("fb", label).unwrap().0;
        assert!(score("fb") > score("FB"));
        assert!(score("FB") > score("fbx"));
        assert!(score("fbx") > score("FBx"));
        assert!(score("FBx") > score("fooBar"));
        assert!(score("fooBar") > score("foobar"));
        assert!(score("foo_bar") > score("foobar"));
        assert_eq!(fuzzy_match("ab", "xaab").unwrap().1, [2, 3]);
        assert_eq!(fuzzy_match("é值", "Élan_值").unwrap().1, [0, 6]);
        assert!(fuzzy_match("bb", "ab").is_none());
    }
    #[test]
    fn alias_highlights_only_label_boundaries_and_pages_clamp() {
        let mut alias = CompletionItem::new("值", CompletionKind::Variable);
        alias.filter_text = "abc".into();
        let mut session = CompletionSession::new(
            vec![alias, CompletionItem::new("abc123", CompletionKind::Text)],
            "abc",
        );
        assert_eq!(session.selected().unwrap().label, "值");
        assert!(session.matches()[0].highlights.is_empty());
        for key in [IdeKey::Down, IdeKey::PageUp, IdeKey::PageDown, IdeKey::Up] {
            assert!(session.navigate(key, 10));
            assert_eq!(
                session.selected_index(),
                usize::from(matches!(key, IdeKey::Down | IdeKey::PageDown))
            );
        }
        session.filter("missing");
        assert!(session.selected().is_none());
    }
    #[test]
    fn snippet_expands_mirrors_utf8_and_escapes() {
        let item = CompletionItem::snippet("test", r"$1 / ${1:值} / \$0$0");
        assert_eq!(item.insert_text, "值 / 值 / $0");
        assert_eq!(item.snippet_tabstops[1].range, 6..9);
        assert_eq!(item.snippet_tabstops[2].range, 14..14);
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;
    #[test]
    fn escaped_defaults_are_decoded_before_recording_utf8_ranges() {
        let item = CompletionItem::snippet("demo", r"${1:a\}b} ${2:\$值} $1 ${3:\\}$0");
        assert_eq!(item.insert_text, r"a}b $值 a}b \");
        for (stop, expected) in item
            .snippet_tabstops
            .iter()
            .zip(["a}b", "$值", "a}b", "\\", ""])
        {
            assert_eq!(&item.insert_text[stop.range.clone()], expected);
        }
    }
    #[test]
    fn folded_prefix_beats_later_case_sensitive_run() {
        let (score, indices) = fuzzy_match("format", "FORMAT_format").unwrap();
        assert_eq!(indices, [0, 1, 2, 3, 4, 5]);
        assert!(score > fuzzy_match("format", "forma_t").unwrap().0);
        assert!(fuzzy_match("format", "FORMAT").unwrap().0 > score);
        assert_eq!(fuzzy_match("ké", "KÉ_ké").unwrap().1, [0, 3]);
    }
}
