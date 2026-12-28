//! Host-injectable `before_input` filter hook and declarative policies for `fret-core` editors.
//!
//! Policies run strictly at draft mutation/commit boundaries (typing, paste, cut, deletion,
//! semantic edits, and final IME commit) and **never** interrupt active IME preedit composition.
//! Filtered or rewritten text stays inside [`EditBuffer`] so secret inputs remain zeroize-safe.

use std::{
    fmt,
    ops::{Deref, Range},
    sync::Arc,
};

use zeroize::Zeroize;

use super::{buffer::EditBuffer, edit::limit_to_scalar_budget};

/// Semantic category of an incoming edit passed to a [`BeforeInputPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BeforeInputKind {
    /// Ordinary character or short text insertion.
    InsertText,
    /// Clipboard or primary-selection paste.
    InsertPaste,
    /// Final commit of an active or pending IME composition.
    InsertFromComposition,
    /// Explicit newline insertion in a multiline editor.
    InsertLineBreak,
    /// Programmatic, accessibility, or UTF-16 range replacement.
    InsertReplacement,
    /// Backward deletion (Backspace).
    DeleteContentBackward,
    /// Forward deletion (Delete).
    DeleteContentForward,
    /// Selection cut to clipboard.
    DeleteByCut,
    /// Generic content removal (such as clearing the field).
    DeleteContent,
}

/// Read-only context supplied to a custom [`BeforeInputHook`] before mutating the draft.
///
/// For `SemanticsFlags::SECRET` inputs, [`Self::draft`] returns `None` so custom hooks cannot
/// observe or accidentally log existing secret plaintext while still validating length and
/// incoming replacement text.
#[derive(Clone)]
pub struct BeforeInputEvent<'a> {
    kind: BeforeInputKind,
    range: Range<usize>,
    data: &'a str,
    draft: Option<&'a str>,
    context: Option<&'a dyn InputTextContext>,
    is_secret: bool,
    current_len_bytes: usize,
    current_len_scalars: usize,
    replaced_scalars: usize,
    inserted_scalars: usize,
}

impl fmt::Debug for BeforeInputEvent<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BeforeInputEvent")
            .field("kind", &self.kind)
            .field("range", &self.range)
            .field("is_secret", &self.is_secret)
            .field("current_len_bytes", &self.current_len_bytes)
            .field("current_len_scalars", &self.current_len_scalars)
            .field("replaced_scalars", &self.replaced_scalars)
            .field("inserted_scalars", &self.inserted_scalars)
            .finish()
    }
}

impl<'a> BeforeInputEvent<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        kind: BeforeInputKind,
        range: Range<usize>,
        data: &'a str,
        draft: &'a dyn InputTextContext,
        is_secret: bool,
        current_len_scalars: usize,
        replaced_scalars: usize,
    ) -> Self {
        Self {
            kind,
            range,
            data,
            draft: if is_secret {
                None
            } else {
                draft.as_contiguous()
            },
            context: (!is_secret).then_some(draft),
            is_secret,
            current_len_bytes: draft.len_bytes(),
            current_len_scalars,
            replaced_scalars,
            inserted_scalars: data.chars().count(),
        }
    }

    /// Semantic category of this edit.
    #[inline]
    #[must_use]
    pub const fn kind(&self) -> BeforeInputKind {
        self.kind
    }

    /// UTF-8 byte range in the current draft that will be replaced.
    #[inline]
    #[must_use]
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    /// Incoming replacement text (empty for pure deletions).
    #[inline]
    #[must_use]
    pub const fn data(&self) -> &'a str {
        self.data
    }

    /// Contiguous draft for public editors. Fragmented drafts and secrets return `None`.
    /// Use [`Self::slice_around`] for bounded access across chunks.
    #[inline]
    #[must_use]
    pub const fn draft(&self) -> Option<&'a str> {
        self.draft
    }

    /// Reads a bounded slice of public text even when the draft is fragmented.
    pub fn slice_around(
        &self,
        range: Range<usize>,
        max_bytes: usize,
        out: &mut String,
    ) -> Option<Range<usize>> {
        self.context?.slice_around(range, max_bytes, out)
    }

    /// Whether the target editor is protected by `SemanticsFlags::SECRET`.
    #[inline]
    #[must_use]
    pub const fn is_secret(&self) -> bool {
        self.is_secret
    }

    /// Total UTF-8 byte length of the current draft before applying this edit.
    #[inline]
    #[must_use]
    pub const fn current_len_bytes(&self) -> usize {
        self.current_len_bytes
    }

    /// Total Unicode scalar count of the current draft before applying this edit.
    #[inline]
    #[must_use]
    pub const fn current_len_scalars(&self) -> usize {
        self.current_len_scalars
    }

    /// Number of Unicode scalars inside [`Self::range`] being removed.
    #[inline]
    #[must_use]
    pub const fn replaced_scalars(&self) -> usize {
        self.replaced_scalars
    }

    /// Exact Unicode scalar count of the draft if [`Self::data`] is accepted unchanged.
    #[inline]
    #[must_use]
    pub const fn resulting_scalars(&self) -> usize {
        self.current_len_scalars
            .saturating_sub(self.replaced_scalars)
            .saturating_add(self.inserted_scalars)
    }
}

/// Zeroize-on-drop replacement text returned by [`BeforeInputDecision::Replace`].
#[derive(Clone, Default, PartialEq, Eq)]
pub struct BeforeInputText(EditBuffer);

impl BeforeInputText {
    /// Stores `text` inside an inline-or-scrubbed zeroizing buffer.
    #[must_use]
    pub fn new(text: &str) -> Self {
        Self(EditBuffer::from(text))
    }

    /// Borrows the replacement UTF-8 text.
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub(super) fn into_buffer(self) -> EditBuffer {
        self.0
    }
}

impl From<&str> for BeforeInputText {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for BeforeInputText {
    fn from(mut value: String) -> Self {
        let out = Self::new(&value);
        value.zeroize();
        out
    }
}

impl Deref for BeforeInputText {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Debug for BeforeInputText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<before-input text>")
    }
}

/// Decision returned by a [`BeforeInputHook`] or [`BeforeInputPolicy`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeforeInputDecision {
    /// Proceed with the proposed input unchanged (`0 B` allocation).
    Accept,
    /// Cancel the edit without mutating the draft, selection, or undo history.
    Reject,
    /// Substitute `text` for the proposed insertion (still subject to single-line and `max_length`).
    Replace(BeforeInputText),
}

/// Built-in character set rules for [`BeforeInputPolicy::Charset`].
#[derive(Clone, Copy)]
#[non_exhaustive]
pub enum InputCharset {
    /// Accepts any Unicode scalar value.
    Any,
    /// Accepts ASCII decimal digits (`0`..=`9`).
    AsciiDigits,
    /// Accepts ASCII letters and digits.
    AsciiAlphanumeric,
    /// Accepts ASCII hexadecimal digits (`0`..=`9`, `a`..=`f`, `A`..=`F`).
    Hex,
    /// Accepts signed ASCII integers (`0`..=`9` plus an optional leading `-`).
    Integer,
    /// Accepts signed ASCII decimals (`0`..=`9`, optional leading `-`, at most one `.`).
    Decimal,
    /// Rejects Unicode whitespace characters.
    NoWhitespace,
    /// Accepts characters matching a custom pure predicate (`0 B` allocation).
    Predicate(fn(char) -> bool),
}

impl fmt::Debug for InputCharset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => f.write_str("InputCharset::Any"),
            Self::AsciiDigits => f.write_str("InputCharset::AsciiDigits"),
            Self::AsciiAlphanumeric => f.write_str("InputCharset::AsciiAlphanumeric"),
            Self::Hex => f.write_str("InputCharset::Hex"),
            Self::Integer => f.write_str("InputCharset::Integer"),
            Self::Decimal => f.write_str("InputCharset::Decimal"),
            Self::NoWhitespace => f.write_str("InputCharset::NoWhitespace"),
            Self::Predicate(_) => f.write_str("InputCharset::Predicate(..)"),
        }
    }
}

/// How [`BeforeInputPolicy::Charset`] handles disallowed characters or scalar-budget overflow.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum FilterMode {
    /// Reject the entire edit when any character violates the policy or exceeds `max_scalars`.
    #[default]
    Reject,
    /// Strip disallowed characters and clamp to `max_scalars` at an extended grapheme boundary.
    Strip,
}

type BeforeInputFn = dyn Fn(&BeforeInputEvent<'_>) -> BeforeInputDecision + Send + Sync;

/// Thread-safe (`Send + Sync`) host callback evaluated before mutating an editor draft.
#[derive(Clone)]
pub struct BeforeInputHook(Arc<BeforeInputFn>);

impl BeforeInputHook {
    /// Wraps a `Send + Sync` closure as a reusable before-input hook.
    #[must_use]
    pub fn new(
        hook: impl Fn(&BeforeInputEvent<'_>) -> BeforeInputDecision + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(hook))
    }

    #[inline]
    pub(super) fn evaluate(&self, event: &BeforeInputEvent<'_>) -> BeforeInputDecision {
        (self.0)(event)
    }
}

impl fmt::Debug for BeforeInputHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BeforeInputHook(..)")
    }
}

/// Declarative or custom host-injected input policy evaluated before mutating `EditBuffer`.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub enum BeforeInputPolicy {
    /// Allow all edits unchanged.
    #[default]
    AllowAll,
    /// Enforce a character-set rule and/or Unicode scalar budget.
    Charset {
        /// Allowed character set.
        charset: InputCharset,
        /// Reject invalid input outright or strip disallowed characters into a zeroized buffer.
        mode: FilterMode,
        /// Optional maximum total Unicode scalar count after the edit.
        max_scalars: Option<usize>,
    },
    /// Run a custom host-provided [`BeforeInputHook`].
    Custom(BeforeInputHook),
}

impl BeforeInputPolicy {
    /// Creates a character-set policy with no extra scalar cap.
    #[must_use]
    pub const fn charset(charset: InputCharset, mode: FilterMode) -> Self {
        Self::Charset {
            charset,
            mode,
            max_scalars: None,
        }
    }

    /// Creates a character-set policy paired with a maximum Unicode scalar budget.
    #[must_use]
    pub const fn charset_with_max(
        charset: InputCharset,
        mode: FilterMode,
        max_scalars: usize,
    ) -> Self {
        Self::Charset {
            charset,
            mode,
            max_scalars: Some(max_scalars),
        }
    }

    /// Creates a Unicode scalar length cap policy allowing any character.
    #[must_use]
    pub const fn max_scalars(max: usize, mode: FilterMode) -> Self {
        Self::Charset {
            charset: InputCharset::Any,
            mode,
            max_scalars: Some(max),
        }
    }

    /// Creates a custom host-injected validation/transform hook.
    #[must_use]
    pub fn custom(
        hook: impl Fn(&BeforeInputEvent<'_>) -> BeforeInputDecision + Send + Sync + 'static,
    ) -> Self {
        Self::Custom(BeforeInputHook::new(hook))
    }

    pub(super) fn evaluate(
        &self,
        event: &BeforeInputEvent<'_>,
        draft: &dyn InputTextContext,
    ) -> BeforeInputDecision {
        match self {
            Self::AllowAll => BeforeInputDecision::Accept,
            Self::Custom(hook) => hook.evaluate(event),
            Self::Charset {
                charset,
                mode,
                max_scalars,
            } => evaluate_charset_policy(*charset, *mode, *max_scalars, event, draft),
        }
    }

    /// Maps a UTF-16 offset relative to raw `text` to the corresponding UTF-16 offset inside the
    /// stripped output for [`FilterMode::Strip`] policies (zero heap allocation).
    pub(super) fn map_strip_utf16_offset(
        &self,
        draft: &dyn InputTextContext,
        range: &Range<usize>,
        raw_text: &str,
        raw_rel_u16: usize,
        effective_len_u16: usize,
    ) -> Option<usize> {
        let Self::Charset {
            charset,
            mode: FilterMode::Strip,
            ..
        } = self
        else {
            return None;
        };
        let mut state = CharsetState::new(*charset, draft, range);
        let mut raw_u16 = 0usize;
        let mut kept_u16 = 0usize;
        let mut kept_scalars = 0usize;
        for ch in raw_text.chars() {
            if raw_u16 >= raw_rel_u16 {
                break;
            }
            if state.accept(kept_scalars, ch) {
                kept_u16 += ch.len_utf16();
                kept_scalars += 1;
            }
            raw_u16 += ch.len_utf16();
        }
        Some(kept_u16.min(effective_len_u16))
    }
}

#[derive(Clone, Copy)]
struct CharsetState {
    charset: InputCharset,
    allow_leading_minus: bool,
    blocked_by_trailing_minus: bool,
    has_dot: bool,
    seen_minus: bool,
}

impl CharsetState {
    fn new(charset: InputCharset, draft: &dyn InputTextContext, range: &Range<usize>) -> Self {
        let signed = matches!(charset, InputCharset::Integer | InputCharset::Decimal);
        let trailing_minus = signed
            && range.end < draft.len_bytes()
            && draft.is_char_boundary(range.end + 1)
            && draft.chunk_before(range.end + 1).ends_with('-');
        Self {
            charset,
            allow_leading_minus: range.start == 0 && !trailing_minus,
            blocked_by_trailing_minus: trailing_minus,
            has_dot: matches!(charset, InputCharset::Decimal)
                && (contains_dot(draft, 0..range.start)
                    || contains_dot(draft, range.end..draft.len_bytes())),
            seen_minus: false,
        }
    }

    fn accept(&mut self, idx: usize, ch: char) -> bool {
        if self.blocked_by_trailing_minus {
            return false;
        }
        match self.charset {
            InputCharset::Any => true,
            InputCharset::AsciiDigits => ch.is_ascii_digit(),
            InputCharset::AsciiAlphanumeric => ch.is_ascii_alphanumeric(),
            InputCharset::Hex => ch.is_ascii_hexdigit(),
            InputCharset::NoWhitespace => !ch.is_whitespace(),
            InputCharset::Predicate(pred) => pred(ch),
            InputCharset::Integer => {
                if ch.is_ascii_digit() {
                    true
                } else if ch == '-' && idx == 0 && self.allow_leading_minus && !self.seen_minus {
                    self.seen_minus = true;
                    true
                } else {
                    false
                }
            }
            InputCharset::Decimal => {
                if ch.is_ascii_digit() {
                    true
                } else if ch == '-' && idx == 0 && self.allow_leading_minus && !self.seen_minus {
                    self.seen_minus = true;
                    true
                } else if ch == '.' && !self.has_dot {
                    self.has_dot = true;
                    true
                } else {
                    false
                }
            }
        }
    }
}

fn evaluate_charset_policy(
    charset: InputCharset,
    mode: FilterMode,
    max_scalars: Option<usize>,
    event: &BeforeInputEvent<'_>,
    draft: &dyn InputTextContext,
) -> BeforeInputDecision {
    // Pure deletions always succeed under declarative charset/length policies so users can
    // always backspace out of an over-budget or externally seeded value.
    if event.data.is_empty() {
        return BeforeInputDecision::Accept;
    }

    let retained_scalars = event
        .current_len_scalars
        .saturating_sub(event.replaced_scalars);
    let remaining_budget = max_scalars.map(|max| max.saturating_sub(retained_scalars));

    let mut strip_state = CharsetState::new(charset, draft, &event.range);
    let mut check_state = strip_state;
    let mut all_valid = true;

    for (accepted_chars, ch) in event.data.chars().enumerate() {
        let valid = check_state.accept(accepted_chars, ch);
        if !valid || remaining_budget.is_some_and(|budget| accepted_chars >= budget) {
            all_valid = false;
            break;
        }
    }

    if all_valid {
        return BeforeInputDecision::Accept;
    }

    if mode == FilterMode::Reject {
        return BeforeInputDecision::Reject;
    }

    // FilterMode::Strip: collect charset-valid scalars into a zeroizing `EditBuffer`, then
    // enforce `max_scalars` with real left-context `GraphemeCursor` truncation (e.g. RI flags).
    let mut out = EditBuffer::default();
    let mut kept_scalars = 0usize;
    let mut buf = [0u8; 4];

    for ch in event.data.chars() {
        if strip_state.accept(kept_scalars, ch) {
            let encoded = ch.encode_utf8(&mut buf);
            out.append(encoded);
            kept_scalars += 1;
        }
    }

    if let Some(budget) = remaining_budget
        && kept_scalars > budget
    {
        let keep_len = limit_to_scalar_budget(draft, event.range.start, out.as_str(), budget).len();
        let len = out.len();
        if keep_len < len {
            out.replace(keep_len..len, "");
        }
    }

    if out.is_empty() && event.range.is_empty() {
        return BeforeInputDecision::Reject;
    }
    BeforeInputDecision::Replace(BeforeInputText(out))
}

/// A borrowed UTF-8 draft. Ropes can expose their existing leaf slices directly.
pub trait InputTextContext {
    /// Total byte length.
    fn len_bytes(&self) -> usize;
    /// Whether `byte` is a valid UTF-8 boundary, including the end.
    fn is_char_boundary(&self, byte: usize) -> bool;
    /// A nonempty contiguous suffix ending at the requested valid boundary.
    /// Only byte zero returns the empty string.
    fn chunk_before(&self, end: usize) -> &str;
    /// Full borrowed draft when already contiguous.
    fn as_contiguous(&self) -> Option<&str> {
        None
    }
    /// Counts scalars in a validated range. Indexed documents can use their summaries.
    fn count_scalars(&self, range: Range<usize>) -> usize {
        chunks(self, range).map(|s| s.chars().count()).sum()
    }
    /// Copies a window containing `range`, expanding around it up to `max_bytes`.
    /// Returns its absolute range, or `None` for invalid or over-budget requests.
    fn slice_around(
        &self,
        range: Range<usize>,
        max_bytes: usize,
        out: &mut String,
    ) -> Option<Range<usize>> {
        if range.start > range.end
            || range.len() > max_bytes
            || !self.is_char_boundary(range.start)
            || !self.is_char_boundary(range.end)
        {
            return None;
        }
        let mut start = range.start.saturating_sub((max_bytes - range.len()) / 2);
        let mut end = start.saturating_add(max_bytes).min(self.len_bytes());
        start = end.saturating_sub(max_bytes);
        while !self.is_char_boundary(start) {
            start += 1;
        }
        while !self.is_char_boundary(end) {
            end -= 1;
        }
        out.clear();
        if let Some(text) = self.as_contiguous() {
            out.push_str(&text[start..end]);
        } else {
            let parts: smallvec::SmallVec<[&str; 4]> = chunks(self, start..end).collect();
            out.extend(parts.into_iter().rev());
        }
        Some(start..end)
    }
}

fn chunks<C: InputTextContext + ?Sized>(
    draft: &C,
    mut range: Range<usize>,
) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if range.is_empty() {
            return None;
        }
        let chunk = draft.chunk_before(range.end);
        let len = chunk.len().min(range.len());
        if len == 0 {
            return None;
        }
        range.end -= len;
        Some(&chunk[chunk.len() - len..])
    })
}

fn contains_dot(draft: &dyn InputTextContext, range: Range<usize>) -> bool {
    chunks(draft, range).any(|s| s.contains('.'))
}

impl InputTextContext for &str {
    fn len_bytes(&self) -> usize {
        self.len()
    }
    fn is_char_boundary(&self, byte: usize) -> bool {
        str::is_char_boundary(self, byte)
    }
    fn chunk_before(&self, end: usize) -> &str {
        &self[..end]
    }
    fn as_contiguous(&self) -> Option<&str> {
        Some(self)
    }
}

/// A replacement in pre-transaction UTF-8 coordinates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct InputEdit {
    /// Half-open source range.
    pub range: Range<usize>,
    /// Incoming replacement, scrubbed on drop.
    pub text: BeforeInputText,
}

impl InputEdit {
    /// Creates a replacement or deletion.
    pub fn new(range: Range<usize>, text: impl Into<BeforeInputText>) -> Self {
        Self {
            range,
            text: text.into(),
        }
    }
}

/// A batch of ordered disjoint replacements against one frozen draft.
pub struct InputTransformation<'a> {
    context: &'a dyn InputTextContext,
    edits: &'a [InputEdit],
    kind: BeforeInputKind,
    is_composing: bool,
    secret: bool,
}

impl fmt::Debug for InputTransformation<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InputTransformation")
            .field("kind", &self.kind)
            .field("is_composing", &self.is_composing)
            .finish_non_exhaustive()
    }
}

impl<'a> InputTransformation<'a> {
    /// Checks source boundaries and ordering before calling any filter.
    pub fn new(
        context: &'a dyn InputTextContext,
        edits: &'a [InputEdit],
        kind: BeforeInputKind,
        is_composing: bool,
    ) -> Result<Self, InputRejection> {
        let mut end = 0;
        for edit in edits {
            let r = &edit.range;
            if r.start < end
                || r.start > r.end
                || !context.is_char_boundary(r.start)
                || !context.is_char_boundary(r.end)
            {
                return Err(InputRejection::InvalidRange);
            }
            end = r.end;
        }
        Ok(Self {
            context,
            edits,
            kind,
            is_composing,
            secret: false,
        })
    }
    /// Hides existing text from custom hooks and public context accessors.
    #[must_use]
    pub fn with_secret(mut self, secret: bool) -> Self {
        self.secret = secret;
        self
    }
    /// Public draft before the proposed edits. Protected drafts expose no text.
    pub fn context(&self) -> Option<&dyn InputTextContext> {
        (!self.secret).then_some(self.context)
    }
    /// Atomic edits in source order.
    pub fn edits(&self) -> &[InputEdit] {
        self.edits
    }
    /// Input origin.
    pub fn kind(&self) -> BeforeInputKind {
        self.kind
    }
    /// Whether this is a provisional preedit rather than its final commit.
    pub fn is_composing(&self) -> bool {
        self.is_composing
    }
}

/// Reason a filter refused a transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InputRejection {
    /// Overlapping, unordered or invalid UTF-8 ranges.
    #[error("invalid input range")]
    InvalidRange,
    /// A declarative or custom filter declined the edit.
    #[error("rejected by input policy")]
    Policy,
    /// A change requires the rewrite phase and cannot be applied verbatim.
    #[error("input requires rewriting")]
    RequiresRewrite,
}

/// Rewritten edits with one directed post-transaction UTF-8 selection per replacement.
#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct InputRewrite {
    /// Replacements in original document coordinates.
    pub edits: Vec<InputEdit>,
    /// Mapped anchor and focus pairs in the resulting document.
    pub selections: Vec<[usize; 2]>,
}

/// Read-only phase. Successful validation permits applying the edits verbatim.
pub trait InputValidator {
    /// Accepts the complete transaction or rejects it with a reason.
    fn validate(&self, input: &InputTransformation<'_>) -> Result<(), InputRejection>;
}

/// Mutating phase. Produces a complete candidate without changing the live document.
pub trait InputRewriter {
    /// Returns edits and explicit final selections, or rejects the whole batch.
    fn rewrite(&self, input: &InputTransformation<'_>) -> Result<InputRewrite, InputRejection>;
}

// The edited prefix is a list of borrowed source gaps and accepted replacements.
// Earlier cursors participate in subsequent numeric, length and grapheme checks.
struct Candidate<'a> {
    source: &'a dyn InputTextContext,
    edits: &'a [InputEdit],
    ends: &'a [[usize; 2]],
    deletions: &'a [InputEdit],
    deleted_bytes: usize,
}

impl Candidate<'_> {
    fn suffix(&self) -> (usize, usize) {
        (
            self.edits.last().map_or(0, |e| e.range.end),
            self.ends.last().map_or(0, |e| e[1]),
        )
    }
    fn prefix_chunk(&self, byte: usize) -> Option<&str> {
        if byte > self.len_bytes() {
            return None;
        }
        let index = self.ends.partition_point(|e| e[1] < byte);
        let (original, changed) = if index == 0 {
            (0, 0)
        } else {
            (self.edits[index - 1].range.end, self.ends[index - 1][1])
        };
        if let Some(edit) = self.edits.get(index) {
            let start = self.ends[index][1] - edit.text.len();
            if byte > start {
                return edit.text.get(..byte - start);
            }
        }
        // Walk the retained gaps after the accepted prefix, skipping future deletions.
        let mut end = original + (byte - changed);
        let mut floor = original;
        for edit in self.deletions {
            if end <= edit.range.start {
                break;
            }
            end += edit.range.len();
            floor = edit.range.end;
        }
        if !self.source.is_char_boundary(end) {
            return None;
        }
        let chunk = self.source.chunk_before(end);
        let len = chunk.len().min(end - floor);
        chunk.get(chunk.len() - len..)
    }
}

impl InputTextContext for Candidate<'_> {
    fn len_bytes(&self) -> usize {
        let (old, new) = self.suffix();
        new + (self.source.len_bytes() - old - self.deleted_bytes)
    }
    fn is_char_boundary(&self, byte: usize) -> bool {
        self.prefix_chunk(byte).is_some()
    }
    fn chunk_before(&self, end: usize) -> &str {
        self.prefix_chunk(end).unwrap_or_default()
    }
    fn as_contiguous(&self) -> Option<&str> {
        if self.edits.is_empty() && self.deleted_bytes == 0 {
            self.source.as_contiguous()
        } else {
            None
        }
    }
}

impl BeforeInputPolicy {
    fn transform(
        &self,
        input: &InputTransformation<'_>,
        rewrite: bool,
    ) -> Result<InputRewrite, InputRejection> {
        let mut edits = Vec::new();
        let mut selections = smallvec::SmallVec::<[[usize; 2]; 4]>::new();
        let needs_counts = matches!(
            self,
            Self::Custom(_)
                | Self::Charset {
                    max_scalars: Some(_),
                    ..
                }
        ) && !input.is_composing;
        let mut scalars = if needs_counts {
            input.context.count_scalars(0..input.context.len_bytes())
        } else {
            0
        };
        let mut deleted_bytes = input.edits.iter().map(|e| e.range.len()).sum::<usize>();
        if needs_counts {
            scalars -= input
                .edits
                .iter()
                .map(|e| input.context.count_scalars(e.range.clone()))
                .sum::<usize>();
        }
        for (i, edit) in input.edits.iter().enumerate() {
            deleted_bytes -= edit.range.len();
            let draft = Candidate {
                source: input.context,
                edits: if rewrite { &edits } else { &input.edits[..i] },
                ends: &selections,
                deletions: &input.edits[i + 1..],
                deleted_bytes,
            };
            let (old, new) = draft.suffix();
            let start = new + (edit.range.start - old);
            let replaced = if needs_counts {
                input.context.count_scalars(edit.range.clone())
            } else {
                0
            };
            let decision = if input.is_composing {
                BeforeInputDecision::Accept
            } else {
                let event = BeforeInputEvent::new(
                    input.kind,
                    start..start + edit.range.len(),
                    &edit.text,
                    &draft,
                    input.secret,
                    scalars + replaced,
                    replaced,
                );
                self.evaluate(&event, &draft)
            };
            let replacement = match decision {
                BeforeInputDecision::Reject => return Err(InputRejection::Policy),
                BeforeInputDecision::Replace(_) if !rewrite => {
                    return Err(InputRejection::RequiresRewrite);
                }
                BeforeInputDecision::Replace(text) => Some(text),
                BeforeInputDecision::Accept => None,
            };
            let text = replacement.as_ref().unwrap_or(&edit.text);
            if needs_counts {
                scalars += text.chars().count();
            }
            selections.push([start + text.len(); 2]);
            if rewrite {
                edits.push(InputEdit::new(
                    edit.range.clone(),
                    replacement.unwrap_or_else(|| edit.text.clone()),
                ));
            }
        }
        Ok(InputRewrite {
            edits,
            selections: if rewrite {
                selections.into_vec()
            } else {
                Vec::new()
            },
        })
    }
}

impl InputValidator for BeforeInputPolicy {
    fn validate(&self, input: &InputTransformation<'_>) -> Result<(), InputRejection> {
        self.transform(input, false).map(drop)
    }
}

impl InputRewriter for BeforeInputPolicy {
    fn rewrite(&self, input: &InputTransformation<'_>) -> Result<InputRewrite, InputRejection> {
        self.transform(input, true)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use fret_render::Rect;

    use super::*;
    use crate::{
        ChangeSource, InputEvent, NodeId, UiTree, Utf16Range,
        semantics::{SemanticsFlags, SemanticsNode},
        text::{
            TextEditConfig, TextLayoutCache, buffer::tests::assert_erased, edit::tests::editor,
        },
    };

    fn preedit(tree: &mut UiTree, id: NodeId, text: &str, selected: Option<Utf16Range>) -> bool {
        tree.dispatch(
            id,
            InputEvent::ImePreedit {
                text: text.into(),
                selection_utf16: selected,
            },
            Default::default(),
        )
        .consumed
    }

    #[test]
    fn before_input_charset_and_length_policies_enforce_reject_and_strip_modes() {
        let (mut tree, id) = editor("");
        assert!(tree.set_text_before_input(
            id,
            Some(BeforeInputPolicy::charset_with_max(
                InputCharset::AsciiDigits,
                FilterMode::Reject,
                4,
            )),
        ));
        assert!(tree.insert_text(id, id, "12", ChangeSource::Keyboard));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "12");
        // Non-digit rejected cleanly without mutating draft.
        assert!(!tree.insert_text(id, id, "a", ChangeSource::Keyboard));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "12");
        // Exceeding max_scalars (4) rejected cleanly.
        assert!(!tree.insert_text(id, id, "345", ChangeSource::Keyboard));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "12");
        assert!(tree.insert_text(id, id, "34", ChangeSource::Keyboard));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "1234");

        // Switch to Strip mode: strips non-digits and clamps to budget.
        assert!(tree.set_text_before_input(
            id,
            Some(BeforeInputPolicy::charset_with_max(
                InputCharset::Decimal,
                FilterMode::Strip,
                6,
            )),
        ));
        tree.set_text_authoritative(id, "").unwrap();
        assert!(tree.paste_text(id, "-1a2.3.4567", ChangeSource::Keyboard));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "-12.34");
    }

    #[test]
    fn before_input_never_interrupts_active_ime_preedit_and_validates_on_commit() {
        let (mut tree, id) = editor("");
        assert!(tree.set_text_before_input(
            id,
            Some(BeforeInputPolicy::charset(
                InputCharset::AsciiDigits,
                FilterMode::Reject,
            )),
        ));

        // 1. Active IME preedit with Latin phonetic text MUST NOT be blocked!
        assert!(preedit(&mut tree, id, "yi", None));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "yi");
        assert!(tree.marked_range_utf16(id).is_some());

        // 2. Committing disallowed text rejects cleanly AND clears the preedit mark!
        assert!(!tree.commit_text(id, id, "一", ChangeSource::Keyboard));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "");
        assert!(tree.marked_range_utf16(id).is_none());

        // 3. Committing allowed digits after phonetic preedit succeeds!
        assert!(preedit(&mut tree, id, "san", None));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "san");
        assert!(tree.commit_text(id, id, "3", ChangeSource::Keyboard));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "3");
        assert!(tree.marked_range_utf16(id).is_none());
    }

    #[test]
    fn before_input_protects_secret_draft_and_scrubs_replaced_heap_buffers() {
        let (mut tree, id) = editor("initial-secret-value-over-24-bytes");
        tree.node_mut(id)
            .unwrap()
            .set_semantics(Some(
                SemanticsNode::default().with(|n| n.flags = SemanticsFlags::SECRET),
            ))
            .unwrap();
        assert!(tree.text_edit(id).unwrap().draft().is_empty());
        let seed = "initial-secret-value-over-24-bytes";
        tree.set_text_authoritative_str(id, seed).unwrap();
        assert!(tree.set_text_selection_utf16(id, [seed.len(); 2]));

        let observed_secret = Arc::new(AtomicUsize::new(0));
        let observed_clone = Arc::clone(&observed_secret);
        assert!(tree.set_text_before_input(
            id,
            Some(BeforeInputPolicy::custom(move |ev| {
                assert!(ev.is_secret());
                // Secret draft must NEVER be exposed to custom hooks!
                assert!(ev.draft().is_none());
                assert!(ev.current_len_bytes() > 24);
                observed_clone.fetch_add(1, Ordering::Relaxed);
                BeforeInputDecision::Replace(BeforeInputText::new("filtered-secret-payload-99999"))
            })),
        ));

        assert!(tree.insert_text(id, id, "raw", ChangeSource::Keyboard));
        assert_eq!(observed_secret.load(Ordering::Relaxed), 1);
        assert!(
            tree.text_edit(id)
                .unwrap()
                .draft()
                .ends_with("filtered-secret-payload-99999")
        );

        // Unmounting/erasing the secret editor still zeroize-scrubs the heap buffer.
        let address = tree.text_edit(id).unwrap().draft().as_ptr();
        assert_erased(address, || assert!(tree.remove_subtree(id)));
    }

    #[test]
    fn replace_and_select_utf16_invokes_before_input_exactly_once() {
        let (mut tree, id) = editor("ab");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);
        assert!(tree.set_text_before_input(
            id,
            Some(BeforeInputPolicy::custom(move |ev| {
                calls_clone.fetch_add(1, Ordering::Relaxed);
                assert_eq!(ev.kind(), BeforeInputKind::InsertReplacement);
                BeforeInputDecision::Replace(BeforeInputText::new("XY"))
            })),
        ));
        assert!(tree.replace_and_select_utf16(id, id, Utf16Range::new(1, 2), "z", [2, 2]));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(tree.text_edit(id).unwrap().draft(), "aXY");
        assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(3, 3)));
    }

    #[test]
    fn blur_and_set_text_editing_false_enforce_before_input_on_ime_autocommit() {
        // P1-6: Blur / set_text_editing(false) must route pending IME preedit through BeforeInputPolicy!
        let (mut tree, id) = editor("9");
        assert!(tree.set_text_before_input(
            id,
            Some(BeforeInputPolicy::charset(
                InputCharset::AsciiDigits,
                FilterMode::Reject,
            )),
        ));
        assert!(preedit(&mut tree, id, "nihao", None));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "9nihao");

        // Ending editing rejects disallowed preedit, restores `"9"`, and clears mark cleanly.
        tree.set_text_editing(id, false);
        assert!(!tree.is_text_editing(id));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "9");
        assert!(tree.marked_range_utf16(id).is_none());

        // Under Strip mode, ending editing commits the stripped digits!
        tree.set_text_editing(id, true);
        assert!(tree.set_text_before_input(
            id,
            Some(BeforeInputPolicy::charset(
                InputCharset::AsciiDigits,
                FilterMode::Strip,
            )),
        ));
        assert!(preedit(&mut tree, id, "a7b", None));
        tree.set_text_editing(id, false);
        assert_eq!(tree.text_edit(id).unwrap().draft(), "97");
        assert!(tree.marked_range_utf16(id).is_none());
    }

    #[test]
    fn replace_and_select_utf16_rejects_wrong_root_or_disabled_before_policy_or_mark_clear() {
        // P1-7: Wrong root, wrong seat, or non-editable node must have ZERO side effects!
        let (mut tree, id) = editor("5");
        let other_root = tree.spawn(crate::NodeKind::Box, crate::NodeStyle::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);
        assert!(tree.set_text_before_input(
            id,
            Some(BeforeInputPolicy::custom(move |_| {
                calls_clone.fetch_add(1, Ordering::Relaxed);
                BeforeInputDecision::Reject
            })),
        ));
        assert!(preedit(&mut tree, id, "abc", None));
        let marked_before = tree.marked_range_utf16(id);
        assert!(marked_before.is_some());

        // 1. Wrong root: hook NOT invoked, mark NOT cleared!
        assert!(!tree.replace_and_select_utf16(
            other_root,
            id,
            marked_before.unwrap(),
            "xyz",
            [4, 4]
        ));
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(tree.marked_range_utf16(id), marked_before);
        assert_eq!(tree.text_edit(id).unwrap().draft(), "5abc");

        // 2. Wrong seat: hook NOT invoked, mark NOT cleared!
        let wrong_seat_ok = tree.with_input_origin(id, crate::SeatId(1), |t| {
            t.replace_and_select_utf16(id, id, marked_before.unwrap(), "xyz", [4, 4])
        });
        assert!(!wrong_seat_ok);
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(tree.marked_range_utf16(id), marked_before);
        assert_eq!(tree.text_edit(id).unwrap().draft(), "5abc");

        // 3. Disabled node (retires active editing via lifecycle): hook NOT invoked!
        tree.node_mut(id)
            .unwrap()
            .set_semantics(Some(
                SemanticsNode::default().with(|n| n.flags = SemanticsFlags::DISABLED),
            ))
            .unwrap();
        let draft_after_disable = tree.text_edit(id).unwrap().draft().to_owned();
        assert!(!tree.replace_and_select_utf16(id, id, Utf16Range::new(0, 1), "xyz", [3, 3]));
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(tree.text_edit(id).unwrap().draft(), draft_after_disable);

        // 4. Read-only node: hook NOT invoked!
        tree.node_mut(id)
            .unwrap()
            .set_semantics(Some(
                SemanticsNode::default().with(|n| n.flags = SemanticsFlags::READ_ONLY),
            ))
            .unwrap();
        assert!(!tree.replace_and_select_utf16(id, id, Utf16Range::new(0, 1), "xyz", [3, 3]));
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(tree.text_edit(id).unwrap().draft(), draft_after_disable);
    }

    #[test]
    fn composition_reject_cleanup_clears_dispatched_stamp_across_all_native_entrypoints() {
        // P2-16: Rejecting a composition across `commit_ime_text`, `replace_text_in_range_utf16`,
        // and `replace_and_select_utf16` restores draft/selection, clears mark & pending state,
        // syncs the UiTree text node, clears the seat's dispatched composition stamp (so a
        // subsequent direct `TextCommit` is NOT hijacked by a stale stamp!), and allows fresh IME!
        for entrypoint in 0..3 {
            let (mut tree, id) = editor("7");
            assert!(tree.set_text_before_input(
                id,
                Some(BeforeInputPolicy::charset(
                    InputCharset::AsciiDigits,
                    FilterMode::Reject,
                )),
            ));
            assert!(preedit(&mut tree, id, "nihao", None));
            let mark = tree.marked_range_utf16(id).unwrap();
            let stamp = tree.capture_ime_commit(id).unwrap();
            assert_eq!(tree.active_ime_editors().collect::<Vec<_>>(), vec![id]);

            let rejected = match entrypoint {
                0 => !tree.commit_ime_text(id, stamp, "你好", ChangeSource::Keyboard),
                1 => {
                    !tree.replace_text_in_range_utf16(id, id, mark, "你好", ChangeSource::Keyboard)
                }
                _ => !tree.replace_and_select_utf16(id, id, mark, "你好", [3, 3]),
            };
            assert!(rejected, "entrypoint {entrypoint} must reject non-digits");
            assert_eq!(tree.text_edit(id).unwrap().draft(), "7");
            assert_eq!(
                tree.kind(id).and_then(|k| match k {
                    crate::NodeKind::Text(s) => Some(s.as_str()),
                    _ => None,
                }),
                Some("7")
            );
            assert!(tree.marked_range_utf16(id).is_none());
            assert!(
                tree.active_ime_editors().next().is_none(),
                "entrypoint {entrypoint} must clear active IME editor state"
            );
            // A stale stamp from the rejected composition must no longer apply.
            assert!(!tree.commit_ime_text(id, stamp, "9", ChangeSource::Keyboard));

            // A direct `InputEvent::TextCommit` immediately afterward MUST succeed (if the seat's
            // `dispatched` stamp were leaked, `TextCommit` would consume the stale stamp and fail!).
            assert!(
                tree.dispatch(id, InputEvent::TextCommit("8".into()), Default::default())
                    .consumed,
                "entrypoint {entrypoint} leaked seat dispatched composition stamp"
            );
            assert_eq!(tree.text_edit(id).unwrap().draft(), "78");

            // A fresh subsequent preedit + commit also works cleanly.
            assert!(preedit(&mut tree, id, "jiu", None));
            assert!(tree.commit_text(id, id, "9", ChangeSource::Keyboard));
            assert_eq!(tree.text_edit(id).unwrap().draft(), "789");
        }
    }

    #[test]
    fn replace_and_select_utf16_remaps_selection_cleanly_after_strip_and_trailing_text() {
        // P1-8: `"1a"` with native `[2, 2]` commits `"1"` at `[1, 1]`; trailing text stays aligned!
        let (mut tree, id) = editor("99");
        assert!(tree.set_text_before_input(
            id,
            Some(BeforeInputPolicy::charset(
                InputCharset::AsciiDigits,
                FilterMode::Strip,
            )),
        ));
        // Insert `"1a"` at 0..0 with caret at end of `"1a"` (UTF-16 [2, 2]) -> commits `"199"` at [1, 1].
        assert!(tree.replace_and_select_utf16(id, id, Utf16Range::new(0, 0), "1a", [2, 2]));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "199");
        assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(1, 1)));

        // Insert `"a2b3"` at 0..0 with caret after trailing `"199"` (UTF-16 4 + 3 = 7) -> maps to 2 + 3 = 5.
        assert!(tree.replace_and_select_utf16(id, id, Utf16Range::new(0, 0), "a2b3", [7, 7]));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "23199");
        assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(5, 5)));

        // Mid-insertion caret after `"a4"` inside `"a4b5"` (UTF-16 [2, 2] at offset 0) -> maps to [1, 1]!
        tree.set_text_authoritative(id, "").unwrap();
        assert!(tree.replace_and_select_utf16(id, id, Utf16Range::new(0, 0), "a4b5", [2, 2]));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "45");
        assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(1, 1)));
    }

    #[test]
    fn integer_and_decimal_never_push_leading_minus_into_middle_and_strip_uses_left_ri_context() {
        // P2-14: Inserting `"3"` at offset 0 of `"-12"` must NEVER produce `"3-12"`!
        for charset in [InputCharset::Integer, InputCharset::Decimal] {
            for mode in [FilterMode::Reject, FilterMode::Strip] {
                let (mut tree, id) = editor("-12");
                assert!(
                    tree.set_text_before_input(id, Some(BeforeInputPolicy::charset(charset, mode)))
                );
                assert!(tree.set_text_selection_utf16(id, [0, 0]));
                assert!(!tree.insert_text(id, id, "3", ChangeSource::Keyboard));
                assert_eq!(tree.text_edit(id).unwrap().draft(), "-12");
                // Inserting after `'-'` works cleanly!
                assert!(tree.set_text_selection_utf16(id, [1, 1]));
                assert!(tree.insert_text(id, id, "3", ChangeSource::Keyboard));
                assert_eq!(tree.text_edit(id).unwrap().draft(), "-312");
            }
        }

        // P2-15: Strip + max_scalars uses real left context for regional indicator flag pairs!
        let (mut tree, id) = editor("🇦");
        assert!(tree.set_text_before_input(
            id,
            Some(BeforeInputPolicy::max_scalars(2, FilterMode::Strip)),
        ));
        assert!(tree.set_text_selection_utf16(id, [2, 2]));
        // `"🇦"` + `"🇧🇨🇩"` with max_scalars=2 -> `"🇧"` pairs with `"🇦"` into `"🇦🇧"`!
        assert!(tree.paste_text(id, "🇧🇨🇩", ChangeSource::Keyboard));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "🇦🇧");

        // Now `"🇦🇧"` + `"🇨🇩"` with max_scalars=3 -> budget 1 cannot split `"🇨🇩"`, so rejects!
        assert!(tree.set_text_before_input(
            id,
            Some(BeforeInputPolicy::max_scalars(3, FilterMode::Strip)),
        ));
        assert!(!tree.paste_text(id, "🇨🇩", ChangeSource::Keyboard));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "🇦🇧");
    }

    #[test]
    fn semantic_edit_rejection_rolls_back_newly_created_session_without_closing_existing_session() {
        // P2-17: Rejected semantic edit on an idle editor leaves `is_text_editing == false`.
        let (mut tree, id) = editor("12");
        assert!(tree.set_text_before_input(
            id,
            Some(BeforeInputPolicy::charset(
                InputCharset::AsciiDigits,
                FilterMode::Reject,
            )),
        ));
        tree.set_text_editing(id, false);
        assert!(!tree.is_text_editing(id));
        assert!(!tree.edit_semantic_text_utf16(id, id, Utf16Range::new(2, 2), "abc"));
        assert!(!tree.is_text_editing(id));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "12");

        // When a session was ALREADY active, rejection preserves the active session intact!
        tree.set_text_editing(id, true);
        assert!(tree.is_text_editing(id));
        assert!(!tree.edit_semantic_text_utf16(id, id, Utf16Range::new(2, 2), "abc"));
        assert!(tree.is_text_editing(id));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "12");
    }

    #[test]
    fn tsf_macos_ime_geometry_and_clamping_handle_crlf_and_combining_marks() {
        let (mut tree, id) = editor("");
        tree.set_text_input(
            id,
            Some(TextEditConfig::default().with(|c| c.multiline = true)),
        );
        tree.node_mut(id)
            .unwrap()
            .set_bounds(Rect::new(10.0, 10.0, 260.0, 140.0))
            .unwrap();
        tree.set_text_authoritative(id, "a\r\n\r\ne\u{0301}漢")
            .unwrap();
        assert!(tree.set_focus_in(id, id));

        let mut cache = TextLayoutCache::new();
        assert!(cache.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
        cache.refresh_editor(&mut tree, id, id).unwrap();

        // 1. Mid-CRLF (UTF-16 index 2) and mid-combining-mark (UTF-16 index 6) are rejected by
        //    strict grapheme selection, and snapped cleanly by `normalize_semantic_selection`.
        assert!(!tree.set_text_selection_utf16(id, [2, 2]));
        assert!(!tree.set_text_selection_utf16(id, [6, 6]));
        let edit = tree.text_edit(id).unwrap();
        let norm_crlf = edit
            .normalize_semantic_selection([(2, parley::Affinity::Downstream); 2])
            .unwrap();
        assert_eq!(norm_crlf[0].0, 1); // snapped before `\r\n`
        let norm_comb = edit
            .normalize_semantic_selection([(6, parley::Affinity::Downstream); 2])
            .unwrap();
        assert_eq!(norm_comb[0].0, 5); // snapped before `e\u{0301}`

        // 2. Empty CRLF line (UTF-16 offset 3, right after first `\r\n`, before second `\r\n`):
        //    IME anchor rect must be finite, unclipped, and vertically below line 0!
        assert!(tree.set_text_selection_utf16(id, [0, 0]));
        let line0_ime = tree.ime_query(id, &mut cache).unwrap();
        assert!(tree.set_text_selection_utf16(id, [3, 3]));
        let empty_crlf_ime = tree.ime_query(id, &mut cache).unwrap();
        assert!(!empty_crlf_ime.clipped);
        assert!(empty_crlf_ime.cursor_area.height > 0.0);
        assert!(empty_crlf_ime.cursor_area.y > line0_ime.cursor_area.y);

        // 3. `bounds_for_range_utf16` on sub-cluster CRLF and combining-mark queries produces
        //    valid finite cluster geometry matching `ime_query`.
        let comb_sub = tree
            .bounds_for_range_utf16(id, Utf16Range::new(5, 6), &mut cache)
            .unwrap();
        let comb_full = tree
            .bounds_for_range_utf16(id, Utf16Range::new(5, 7), &mut cache)
            .unwrap();
        assert_eq!(comb_sub, comb_full);
        assert!(comb_full.width > 0.0 && comb_full.height > 0.0);

        // 4. Active IME preedit right on the empty CRLF line produces aligned marked range & caret.
        assert!(preedit(&mut tree, id, "e\u{0301}", None));
        let preedit_ime = tree.ime_query(id, &mut cache).unwrap();
        assert!(!preedit_ime.clipped);
        assert_eq!(preedit_ime.marked_range_utf16, Some(Utf16Range::new(3, 5)));
        assert!(preedit_ime.cursor_area.x >= empty_crlf_ime.cursor_area.x);
        assert!(preedit_ime.cursor_area.height > 0.0);
    }

    #[test]
    fn accepted_inline_before_input_allocates_zero_bytes() {
        let (mut tree, id) = editor("12");
        assert!(tree.set_text_before_input(
            id,
            Some(BeforeInputPolicy::charset(
                InputCharset::AsciiDigits,
                FilterMode::Reject,
            )),
        ));
        // Warm up EditHistory's VecDeque once with the first typing edit.
        assert!(tree.insert_text(id, id, "3", ChangeSource::Keyboard));
        let info = allocation_counter::measure(|| {
            // Rejected edit and coalesced inline accepted edit both allocate strictly 0 B!
            assert!(!tree.insert_text(id, id, "x", ChangeSource::Keyboard));
            assert!(tree.insert_text(id, id, "4", ChangeSource::Keyboard));
        });
        assert_eq!(tree.text_edit(id).unwrap().draft(), "1234");
        assert_eq!(
            (info.count_total, info.bytes_total),
            (0, 0),
            "warmed inline before_input accept/reject should allocate 0 B, got {info:?}"
        );
    }
}
