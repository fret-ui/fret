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
    /// Alternatives in provider order.
    pub choices: Vec<String>,
    descendants: usize,
}

impl SnippetTabstop {
    /// Defines an explicit placeholder in expanded text.
    pub fn new(index: usize, range: Range<usize>) -> Self {
        Self {
            index,
            range,
            choices: Vec::new(),
            descendants: 0,
        }
    }
    /// Attaches the provider's alternatives.
    #[must_use]
    pub fn with_choices(mut self, choices: Vec<String>) -> Self {
        self.choices = choices;
        self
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
    /// Literal insertion. Empty ordinary items default to the label unless explicitly supplied.
    pub insert_text: String,
    /// An explicit empty insertion deletes the replacement range.
    pub explicit_insert: bool,
    /// Unexpanded provider snippet. Parsed only on acceptance.
    pub snippet_template: Option<String>,
    /// Snapshot byte range for a normal edit or the shorter insert alternative.
    pub edit_range: Option<Range<usize>>,
    /// Longer replacement alternative for insert/replace edits.
    pub replace_range: Option<Range<usize>>,
    /// Disjoint edits such as imports, committed with the primary edit.
    pub additional_edits: Vec<(Range<usize>, String)>,
    /// Optional alternative lookup key. Empty uses the label.
    pub filter_text: String,
    /// Explicit stops in the expanded insertion.
    pub snippet_tabstops: Vec<SnippetTabstop>,
}

const MAX_STOPS: usize = 65536;
const MAX_EXPANSION: usize = 16 * 1024 * 1024;
impl CompletionItem {
    // Validate preorder before allocating any per-cursor state. Only parser-owned
    // subtrees may enclose another stop. Explicit ranges must be disjoint.
    pub(crate) fn instance_count(&self, cursors: usize) -> Option<usize> {
        let stops = &self.snippet_tabstops;
        if stops.len() > MAX_STOPS {
            return None;
        }
        let exit = usize::from(!stops.iter().any(|s| s.index == 0));
        let count = stops.len().checked_add(exit)?.checked_mul(cursors)?;
        if count > MAX_STOPS {
            return None;
        }
        let mut bytes = 0usize;
        let mut ancestors = Vec::<usize>::new();
        let mut edge = 0;
        for (i, stop) in stops.iter().enumerate() {
            while let Some(&parent) = ancestors.last() {
                if parent + stops[parent].descendants >= i {
                    break;
                }
                edge = stops[parent].range.end;
                ancestors.pop();
            }
            self.insertion().get(stop.range.clone())?;
            if stop.range.start < edge
                || i + stop.descendants >= stops.len()
                || ancestors.iter().any(|&j| {
                    let p = &stops[j];
                    p.index == stop.index
                        || stop.range.end > p.range.end
                        || i + stop.descendants > j + p.descendants
                })
            {
                return None;
            }
            if stop.descendants > 0 {
                ancestors.push(i);
                edge = stop.range.start;
            } else {
                edge = stop.range.end;
            }
            bytes = choice_bytes(bytes, &stop.choices)?;
        }
        (bytes.checked_mul(cursors)? <= MAX_EXPANSION).then_some(count)
    }
    /// Creates a plain completion.
    pub fn new(label: impl Into<String>, kind: CompletionKind) -> Self {
        Self {
            label: label.into(),
            kind,
            ..Self::default()
        }
    }

    /// Expands numbered placeholders, nested defaults, linked mirrors and choices.
    pub fn snippet(label: impl Into<String>, template: &str) -> Self {
        let mut item = Self::try_snippet(template).unwrap_or_else(|| Self {
            insert_text: template.into(),
            ..Self::default()
        });
        item.kind = CompletionKind::Snippet;
        item.label = label.into();
        item
    }
    /// Expand a provider template, rejecting malformed syntax and unsupported transforms.
    /// Unbound variables expand to their default or empty text.
    pub fn try_snippet(template: &str) -> Option<Self> {
        let mut item = Self::new(String::new(), CompletionKind::Snippet);
        item.explicit_insert = true;
        if template.len() > MAX_EXPANSION {
            return None;
        }
        let mut parser = Parser {
            rest: template,
            stops: MAX_STOPS,
            choices_left: MAX_EXPANSION,
        };
        let parts = parser.parts(0)?;
        let mut defaults = Defaults::new();
        collect_defaults(&parts, &mut defaults);
        let mut size = ExpansionSize::default();
        if size.measure(&parts, &defaults, &mut Vec::new()).is_none()
            || size.stops + usize::from(!size.exit) > MAX_STOPS
        {
            return None;
        }
        item.insert_text.reserve_exact(size.bytes);
        item.snippet_tabstops.reserve_exact(size.stops);
        expand(&parts, &defaults, &mut item);
        Some(item)
    }
    pub(crate) fn insertion(&self) -> &str {
        if !self.explicit_insert && self.insert_text.is_empty() && self.snippet_tabstops.is_empty()
        {
            &self.label
        } else {
            &self.insert_text
        }
    }
}

enum Part {
    Text(String),
    Stop(usize, Option<DefaultValue>),
}
enum DefaultValue {
    Parts(Vec<Part>),
    Choices(Vec<String>),
}
struct Parser<'a> {
    rest: &'a str,
    stops: usize,
    choices_left: usize,
}
impl Parser<'_> {
    fn eat(&mut self, c: char) -> bool {
        if let Some(rest) = self.rest.strip_prefix(c) {
            self.rest = rest;
            true
        } else {
            false
        }
    }
    fn take(&mut self) -> Option<char> {
        let ch = self.rest.chars().next()?;
        self.rest = &self.rest[ch.len_utf8()..];
        Some(ch)
    }
    fn parts(&mut self, depth: usize) -> Option<Vec<Part>> {
        if depth > 32 {
            return None;
        }
        let mut parts = Vec::new();
        let mut text = String::new();
        while let Some(ch) = self.take() {
            match ch {
                '}' if depth > 0 => {
                    if !text.is_empty() {
                        parts.push(Part::Text(text));
                    }
                    return Some(parts);
                }
                '\\' if self.rest.starts_with(['$', '}', '\\']) => text.push(self.take()?),
                '$' => {
                    let braced = self.eat('{');
                    let digits = self.rest.bytes().take_while(u8::is_ascii_digit).count();
                    if digits == 0
                        && self
                            .rest
                            .as_bytes()
                            .first()
                            .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
                    {
                        let len = self
                            .rest
                            .bytes()
                            .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
                            .count();
                        self.rest = &self.rest[len..];
                        if braced && !self.eat('}') {
                            if !self.eat(':') {
                                return None;
                            }
                            if !text.is_empty() {
                                parts.push(Part::Text(std::mem::take(&mut text)));
                            }
                            parts.extend(self.parts(depth + 1)?);
                        }
                        continue;
                    }
                    if digits == 0 && !braced {
                        text.push('$');
                        continue;
                    }
                    self.stops = self.stops.checked_sub(1)?;
                    let index = self.rest[..digits].parse().ok()?;
                    self.rest = &self.rest[digits..];
                    let default = if !braced || self.eat('}') {
                        None
                    } else if self.eat(':') {
                        Some(DefaultValue::Parts(self.parts(depth + 1)?))
                    } else if self.eat('|') {
                        Some(DefaultValue::Choices(self.choices()?))
                    } else {
                        return None;
                    };
                    if !text.is_empty() {
                        parts.push(Part::Text(std::mem::take(&mut text)));
                    }
                    parts.push(Part::Stop(index, default));
                }
                _ => text.push(ch),
            }
        }
        if !text.is_empty() {
            parts.push(Part::Text(text));
        }
        (depth == 0).then_some(parts)
    }
    // Scan escaped separators before reserving the table. A comma-only list
    // is small on the wire but can otherwise allocate millions of Strings.
    fn choices(&mut self) -> Option<Vec<String>> {
        let source = self.rest;
        let mut count = 0;
        let mut left = self.choices_left;
        self.visit_choices(|c| {
            if c.is_none() {
                count += 1;
            }
            left = left.checked_sub(c.map_or(size_of::<String>(), char::len_utf8))?;
            Some(())
        })?;
        self.choices_left = left;
        self.rest = source;
        let mut choices = Vec::with_capacity(count);
        let mut text = String::new();
        self.visit_choices(|c| {
            if let Some(c) = c {
                text.push(c);
            } else {
                choices.push(std::mem::take(&mut text));
            }
            Some(())
        })?;
        Some(choices)
    }
    fn visit_choices(&mut self, mut visit: impl FnMut(Option<char>) -> Option<()>) -> Option<()> {
        loop {
            match self.take()? {
                '|' if self.eat('}') => return visit(None),
                ',' => visit(None)?,
                '\\' if self.rest.starts_with([',', '|', '\\']) => visit(Some(self.take()?))?,
                c => visit(Some(c))?,
            }
        }
    }
}
type Defaults<'a> = std::collections::BTreeMap<usize, &'a DefaultValue>;
fn collect_defaults<'a>(parts: &'a [Part], defaults: &mut Defaults<'a>) {
    for part in parts {
        if let Part::Stop(id, Some(value)) = part {
            defaults.entry(*id).or_insert(value);
            if let DefaultValue::Parts(children) = value {
                collect_defaults(children, defaults);
            }
        }
    }
}
// Walk the resolved defaults before materializing any mirror. Measuring the
// source alone misses both recursive references and exponential fan-out.
#[derive(Default)]
struct ExpansionSize {
    stops: usize,
    bytes: usize,
    choices: usize,
    exit: bool,
}
impl ExpansionSize {
    fn measure(
        &mut self,
        parts: &[Part],
        defaults: &Defaults<'_>,
        path: &mut Vec<usize>,
    ) -> Option<()> {
        for part in parts {
            let bytes = match part {
                Part::Text(text) => text.len(),
                Part::Stop(id, _) => {
                    self.stops = self.stops.checked_add(1)?;
                    self.exit |= *id == 0;
                    if self.stops > MAX_STOPS || path.len() > 32 || path.contains(id) {
                        return None;
                    }
                    match defaults.get(id) {
                        Some(DefaultValue::Parts(children)) => {
                            path.push(*id);
                            self.measure(children, defaults, path)?;
                            path.pop();
                            0
                        }
                        Some(DefaultValue::Choices(choices)) => {
                            self.choices = choice_bytes(self.choices, choices)?;
                            choices[0].len()
                        }
                        None => 0,
                    }
                }
            };
            self.bytes = self.bytes.checked_add(bytes)?;
            if self.bytes > MAX_EXPANSION {
                return None;
            }
        }
        Some(())
    }
}
fn choice_bytes(current: usize, choices: &[String]) -> Option<usize> {
    let bytes = current.checked_add(choices.len().checked_mul(size_of::<String>())?)?;
    let bytes = choices
        .iter()
        .try_fold(bytes, |n, c| n.checked_add(c.len()))?;
    (bytes <= MAX_EXPANSION).then_some(bytes)
}
fn expand(parts: &[Part], defaults: &Defaults<'_>, item: &mut CompletionItem) {
    for part in parts {
        match part {
            Part::Text(text) => item.insert_text.push_str(text),
            Part::Stop(id, _) => {
                let pos = item.snippet_tabstops.len();
                let start = item.insert_text.len();
                item.snippet_tabstops
                    .push(SnippetTabstop::new(*id, start..start));
                match defaults.get(id) {
                    Some(DefaultValue::Parts(children)) => expand(children, defaults, item),
                    Some(DefaultValue::Choices(choices)) => {
                        item.insert_text.push_str(&choices[0]);
                        item.snippet_tabstops[pos].choices.clone_from(choices);
                    }
                    None => {}
                }
                item.snippet_tabstops[pos].range.end = item.insert_text.len();
                item.snippet_tabstops[pos].descendants = item.snippet_tabstops.len() - pos - 1;
            }
        }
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
    /// Return to the previous live placeholder.
    BackTab,
    /// Commit the selected completion.
    Enter,
    /// Dismiss the top interaction.
    Escape,
    /// Accept the next inline word.
    CtrlRight,
}

/// Choice of primary range for insert/replace completions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CompletionInsertMode {
    /// Preserve the suffix after the caret.
    Insert,
    /// Replace the whole provider range.
    #[default]
    Replace,
}
/// Exact document and request authority for an asynchronous completion.
#[derive(Debug, Clone)]
pub struct CompletionBinding {
    store: fret_editor_core::StoreId,
    key: fret_editor_core::DocumentKey,
    revision: u64,
    rope: fret_editor_core::RopeId,
    request_byte: usize,
    authority: std::sync::Weak<()>,
    pub(crate) target: Option<fret_core::text::TextTargetStamp>,
}
impl CompletionBinding {
    /// The provider keeps the only strong reference while this request is current.
    pub fn new(
        store: fret_editor_core::StoreId,
        key: fret_editor_core::DocumentKey,
        revision: u64,
        rope: fret_editor_core::RopeId,
        request_byte: usize,
        authority: std::sync::Weak<()>,
    ) -> Self {
        Self {
            store,
            key,
            revision,
            rope,
            request_byte,
            authority,
            target: None,
        }
    }
    /// Check the synchronized view, live store and single request caret together.
    pub fn matches(&self, view: &crate::EditorView) -> bool {
        self.authority.strong_count() != 0
            && view.document_key() == self.key
            && view.revision() == self.revision
            && view.rope().id() == self.rope
            && view.selection().len() == 1
            && view.selection().primary().is_collapsed()
            && view.selection().primary().head == self.request_byte
            && view.matches_live_completion(self.store, self.target)
    }
}
/// Filtered provider list and keyboard selection. Ranking ties preserve provider order.
#[derive(Debug, Clone, Default)]
pub struct CompletionSession {
    // Stable across navigation, unlike the generation guarding deferred edits.
    pub(crate) batch_gen: u64,
    pub(crate) snapshot: Option<CompletionBinding>,
    pub(crate) mode: CompletionInsertMode,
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
    /// Bind provider coordinates once. Clones retain their original authority.
    pub fn for_snapshot(mut self, binding: CompletionBinding) -> Self {
        self.snapshot.get_or_insert(binding);
        self
    }
    /// Choose how insert/replace alternatives are accepted.
    pub fn with_insert_mode(mut self, mode: CompletionInsertMode) -> Self {
        self.mode = mode;
        self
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

#[derive(Debug)]
struct LiveStop {
    id: usize,
    subtree_end: usize,
    index: usize,
    range: Range<usize>,
    primary: bool,
    choices: Vec<String>,
}
#[derive(Debug, Default)]
pub(crate) struct SnippetSession {
    // Source preorder disambiguates adjacent empty stops and equal nested ranges.
    stops: Vec<LiveStop>,
    current: Option<usize>,
    linked: Option<SelectionSet>,
}
impl SnippetSession {
    pub fn with_capacity(n: usize) -> Self {
        Self {
            stops: Vec::with_capacity(n),
            ..Self::default()
        }
    }
    pub fn valid_on(&self, rope: &crate::Rope) -> bool {
        self.stops.iter().all(|s| {
            [s.range.start, s.range.end]
                .into_iter()
                .all(|p| rope.is_valid_cursor_boundary(p) && rope.snap_grapheme_floor(p) == p)
        })
    }
    pub fn add(&mut self, item: &CompletionItem, start: usize, primary: bool) {
        let mut exit = false;
        for stop in &item.snippet_tabstops {
            exit |= stop.index == 0;
            let id = self.stops.len();
            self.stops.push(LiveStop {
                id,
                subtree_end: id + stop.descendants,
                index: stop.index,
                choices: stop.choices.clone(),
                range: start + stop.range.start..start + stop.range.end,
                primary,
            });
        }
        if !exit {
            let end = start + item.insertion().len();
            self.stops.push(LiveStop {
                id: self.stops.len(),
                subtree_end: self.stops.len(),
                index: 0,
                choices: Vec::new(),
                range: end..end,
                primary,
            });
        }
    }
    pub fn active(&self) -> bool {
        self.current.is_some()
    }
    fn select(&mut self, index: usize, rope: &crate::Rope) -> Option<SelectionSet> {
        let selected: Vec<_> = self
            .stops
            .iter()
            .filter(|s| s.index == index)
            .map(|s| (SelectionRange::new(s.range.start, s.range.end), s.primary))
            .collect();
        if index == 0 {
            *self = Self::default();
        } else {
            self.current = Some(index);
        }
        if selected.is_empty() {
            return None;
        }
        let mirrors = selected.len() > 1;
        let selection = crate::tagged_selection(rope, selected);
        self.linked = (index != 0 && mirrors).then(|| selection.clone());
        Some(selection)
    }
    pub fn advance(&mut self, rope: &crate::Rope) -> Option<SelectionSet> {
        let next = self
            .stops
            .iter()
            .map(|s| s.index)
            .filter(|&i| i > self.current.unwrap_or(0))
            .min()
            .unwrap_or(0);
        self.select(next, rope)
    }
    pub fn retreat(&mut self, rope: &crate::Rope) -> Option<SelectionSet> {
        let current = self.current?;
        let prev = self
            .stops
            .iter()
            .map(|s| s.index)
            .filter(|&i| i > 0 && i < current)
            .max()?;
        self.select(prev, rope)
    }
    pub fn choices(&self, selection: &SelectionSet) -> Option<&[String]> {
        let index = self.current?;
        let mut group = self.stops.iter().filter(|s| s.index == index);
        let choices = &group.next()?.choices;
        if choices.is_empty() || group.any(|s| s.choices != *choices) {
            return None;
        }
        if !self.linked(selection) {
            let mut ranges = self.ranges();
            let range = ranges.next()?;
            let cursor = selection.primary();
            if !selection.is_single()
                || ranges.next().is_some()
                || cursor.from() < range.start
                || cursor.to() > range.end
            {
                return None;
            }
        }
        Some(choices)
    }
    pub fn ranges(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        self.stops
            .iter()
            .filter(|s| Some(s.index) == self.current)
            .map(|s| s.range.clone())
    }
    pub fn linked(&self, selection: &SelectionSet) -> bool {
        self.linked.as_ref() == Some(selection)
    }
    // Physical carets may coincide. Project a single relative edit through
    // every live occurrence, preserving preorder even at a shared seam.
    pub fn targets(&self, selection: &SelectionSet) -> Vec<Range<usize>> {
        if self.linked(selection) {
            let mut physical = selection.iter().map(|s| s.range()).peekable();
            let mut last: Option<Range<usize>> = None;
            let mut result = Vec::new();
            for stop in self.ranges() {
                let Some(target) = physical
                    .peek()
                    .filter(|r| r.start >= stop.start && r.end <= stop.end)
                    .cloned()
                    .or_else(|| last.as_ref().filter(|r| r.is_empty()).cloned())
                else {
                    break;
                };
                if target.start < stop.start || target.end > stop.end {
                    break;
                }
                if physical.peek() == Some(&target) {
                    physical.next();
                }
                last = Some(target.clone());
                result.push(target);
            }
            if physical.next().is_none() && result.len() == self.ranges().count() {
                return result;
            }
        }
        selection.iter().map(|s| s.range()).collect()
    }
    pub fn can_map_parallel(&self, before: &SelectionSet) -> bool {
        self.active() && (self.linked(before) || before.is_single() && self.ranges().count() == 1)
    }
    // A selection move may narrow every occurrence identically. A detached
    // group can only regain authority through explicit snippet navigation.
    pub fn move_selection(&mut self, selection: &SelectionSet) {
        if self.linked.is_none() || self.linked(selection) {
            return;
        }
        self.linked = self.symmetric(selection).map(|()| selection.clone());
    }
    fn symmetric(&self, selection: &SelectionSet) -> Option<()> {
        let first = self.ranges().next()?;
        let first_cursor = selection.iter().next()?;
        let anchor = first_cursor.anchor.checked_sub(first.start)?;
        let head = first_cursor.head.checked_sub(first.start)?;
        let mut cursors = selection.iter();
        let mut last = None;
        for stop in self.ranges() {
            if anchor.max(head) > stop.len() {
                return None;
            }
            let expected = (stop.start + anchor, stop.start + head);
            if last != Some(expected) {
                let cursor = cursors.next()?;
                if (cursor.anchor, cursor.head) != expected {
                    return None;
                }
                last = Some(expected);
            }
        }
        cursors.next().is_none().then_some(())
    }
    // A splice can join two previously valid sites into one grapheme or CRLF.
    // Revoke all navigation and choice authority if even a future stop is unsafe.
    pub fn revalidate(&mut self, rope: &crate::Rope, selection: &SelectionSet) {
        if !self.valid_on(rope) || self.linked.is_some() && self.symmetric(selection).is_none() {
            *self = Self::default();
        }
    }
    pub fn map_boundaries(&mut self, map: impl Fn(usize) -> usize, after: &SelectionSet) {
        for s in &mut self.stops {
            s.range = map(s.range.start)..map(s.range.end);
        }
        if self.linked.is_some() {
            self.linked = Some(after.clone());
        }
    }
    pub fn map_parallel(&mut self, edits: &[(usize, usize, isize)], after: &SelectionSet) {
        let owners: Vec<_> = self
            .stops
            .iter()
            .filter(|s| Some(s.index) == self.current)
            .map(|s| (s.id, s.subtree_end))
            .collect();
        let delta = |n: usize| if n == 0 { 0 } else { edits[n - 1].2 };
        self.stops.retain_mut(|s| {
            let r = &mut s.range;
            let before = edits.partition_point(|&(_, to, _)| to < r.start);
            if r.start == r.end {
                let left = edits
                    .partition_point(|&(from, to, _)| to < r.start || to == r.start && from < to);
                if left < edits.len() && edits[left].0 < r.start {
                    return false;
                }
                let end = edits.partition_point(|&(_, to, _)| to <= r.start);
                // At either endpoint only descendants belong to the overwritten
                // placeholder. Independent siblings can occupy the same byte.
                let descendant = |i: usize| owners[i].0 < s.id && s.id <= owners[i].1;
                if before < left && descendant(before)
                    || edits.get(end).is_some_and(|&(from, to, _)| {
                        from == r.start && from < to && descendant(end)
                    })
                {
                    return false;
                }
                let a = left + owners[left..end].partition_point(|&(id, _)| id < s.id);
                let b = left + owners[left..end].partition_point(|&(id, _)| id <= s.subtree_end);
                *r = r.start.saturating_add_signed(delta(a))..r.end.saturating_add_signed(delta(b));
                return true;
            }
            let mut left = before;
            let mut right = before;
            for (i, &(from, to, _)) in edits.iter().enumerate().skip(before) {
                if from > r.end {
                    break;
                }
                let (owner, last) = owners.get(i).copied().unwrap_or((usize::MAX, usize::MAX));
                let contains_owner = (s.id..=s.subtree_end).contains(&owner);
                // An overwritten subtree dies even when a child shares a parent endpoint.
                if owner < s.id && s.id <= last && from <= r.start && to >= r.end && from < to {
                    return false;
                }
                if to == r.start && (from < to || owner < s.id) {
                    left = i + 1;
                    right = i + 1;
                    continue;
                }
                if from == r.end && (from < to || !contains_owner) {
                    break;
                }
                if from < r.start || to > r.end {
                    return false;
                }
                right = i + 1;
            }
            *r = r.start.saturating_add_signed(delta(left))
                ..r.end.saturating_add_signed(delta(right));
            true
        });
        if self.linked.is_some() {
            self.linked = Some(after.clone());
        }
    }
    pub fn map(&mut self, desc: &ChangeDesc) {
        self.linked = None;
        self.stops.retain_mut(|s| {
            let r = &mut s.range;
            let active = Some(s.index) == self.current;
            if active || !s.choices.is_empty() && desc.touches_range(r.start, r.end) {
                s.choices.clear();
            }
            let start = desc.map_pos(
                r.start,
                if active {
                    MapAssoc::Before
                } else {
                    MapAssoc::After
                },
            );
            let end = desc.map_pos(
                r.end,
                if active {
                    MapAssoc::After
                } else {
                    MapAssoc::Before
                },
            );
            if r.start != r.end && end <= start {
                return false;
            }
            *r = start..end.max(start);
            true
        });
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

    #[test]
    fn provider_variables_preserve_nested_stops_and_reject_transforms() {
        let item = CompletionItem::try_snippet(
            r"$TM_FILENAME:${TM_FILENAME:untitled}:${TM_SELECTED_TEXT}:${DEFAULT:${1:body}}:$1",
        )
        .unwrap();
        assert_eq!(item.insert_text, ":untitled::body:body");
        assert_eq!(item.snippet_tabstops.len(), 2);
        assert!(CompletionItem::try_snippet("${VAR/regex/fmt/flags}").is_none());
    }
}
