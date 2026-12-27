//! Stateful line tokenization with incremental decoration updates.
use crate::{ChangeDesc, Decoration, RangeSet, RangeSetBuilder, RangeValue, Rope};
use fret_render::Color;
use std::ops::Range;

/// Semantic classes available to a host palette.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum HighlightTokenKind {
    /// Language keyword.
    Keyword,
    /// At-prefixed directive.
    Directive,
    /// Type or component name.
    Type,
    /// Token schema path.
    TokenRef,
    /// Literal or formatted string.
    String,
    /// Number, dimension or hex color.
    Number,
    /// Line or block comment.
    Comment,
    /// Operator.
    Operator,
    /// Delimiter.
    Punctuation,
    /// Ordinary name.
    #[default]
    Identifier,
    /// Error annotation.
    DiagnosticError,
    /// Warning annotation.
    DiagnosticWarning,
}

use HighlightTokenKind as Kind;

/// State zero starts the document. Equal fingerprints must imply identical future tokenization.
pub trait LineTokenizer {
    /// Emits line-relative byte spans, returning the outgoing state fingerprint.
    fn tokenize_line(
        &self,
        line: &str,
        state: u64,
        emit: &mut dyn FnMut(Range<usize>, HighlightTokenKind),
    ) -> u64;
}

/// Cache for a single tokenizer and palette. Rebuild when either changes.
#[derive(Debug, Default)]
pub struct HighlightState {
    rope: Rope,
    states: Vec<u64>,
    marks: RangeSet<Decoration>,
}

impl HighlightState {
    /// Cached syntax layer suitable for viewport projection.
    pub fn decorations(&self) -> &RangeSet<Decoration> {
        &self.marks
    }

    /// Incoming fingerprint of a cached line (`0` for line `0`).
    pub fn incoming_fingerprint(&self, line: usize) -> u64 {
        if line == 0 {
            0
        } else {
            self.states.get(line - 1).copied().unwrap_or(0)
        }
    }

    /// Outgoing fingerprint of a cached line.
    pub fn fingerprint(&self, line: usize) -> Option<u64> {
        self.states.get(line).copied()
    }

    /// Tokenizes the entire document and returns the number of lines visited.
    pub fn rebuild(
        &mut self,
        rope: &Rope,
        lexer: &impl LineTokenizer,
        style: impl Fn(Kind) -> Decoration,
    ) -> usize {
        self.rope = rope.clone();
        self.states.clear();
        self.states.resize(rope.line_count(), 0);
        let mut marks = RangeSetBuilder::new();
        self.refresh(0..rope.line_count(), lexer, &style, &mut marks);
        self.marks = marks.build();
        rope.line_count()
    }

    /// Aligns cached line endings across edits, stops each dirty run on state convergence, and
    /// records the exact line ranges whose syntax tokens changed into `dirty_lines`.
    pub fn apply_change_desc_dirty(
        &mut self,
        rope: &Rope,
        desc: &ChangeDesc,
        lexer: &impl LineTokenizer,
        style: impl Fn(Kind) -> Decoration,
        dirty_lines: &mut Vec<Range<usize>>,
    ) -> usize {
        dirty_lines.clear();
        if self.states.is_empty()
            || self.rope.len_bytes() != desc.length()
            || rope.len_bytes() != desc.new_length()
            // Avoid multiple tree descents per hunk when a full scan costs less.
            || desc.sections().len() > 64 && desc.sections().len() > rope.line_count() / 2
        {
            dirty_lines.push(0..rope.line_count());
            return self.rebuild(rope, lexer, style);
        }
        let Some(runs) = desc.line_runs(&self.rope, rope, false) else {
            dirty_lines.push(0..rope.line_count());
            return self.rebuild(rope, lexer, style);
        };
        if runs.is_empty() {
            return 0;
        }
        // Copy each unchanged gap at most once. Preserve each run's outgoing
        // fingerprint for the convergence test, even across line insertions.
        if runs.iter().any(|(a, b)| a.len() != b.len()) {
            let mut aligned = Vec::with_capacity(rope.line_count());
            let mut prev = 0;
            for (old, new) in &runs {
                aligned.extend_from_slice(&self.states[prev..old.start]);
                aligned.resize(new.end - 1, 0);
                aligned.push(self.states[old.end - 1]);
                prev = old.end;
            }
            aligned.extend_from_slice(&self.states[prev..]);
            self.states = aligned;
        }
        self.rope = rope.clone();
        let mut add = RangeSetBuilder::new();
        let mut dirty = Vec::new();
        let mut through = 0;
        let mut count = 0;
        for (_, run) in runs {
            let first = run.start.max(through);
            if first < run.end {
                through = self.refresh(first..run.end, lexer, &style, &mut add);
                count += through - first;
                dirty_lines.push(first..through);
                let offset = |line| rope.line_start_byte(line).unwrap_or(rope.len_bytes());
                dirty.push(offset(first)..offset(through));
            }
        }
        self.marks = self.marks.replace_token_runs(desc, &dirty, add.build());
        count
    }

    /// Aligns cached line endings across edits, then stops each dirty run on state convergence.
    pub fn apply_change_desc(
        &mut self,
        rope: &Rope,
        desc: &ChangeDesc,
        lexer: &impl LineTokenizer,
        style: impl Fn(Kind) -> Decoration,
    ) -> usize {
        let mut dirty_lines = Vec::new();
        self.apply_change_desc_dirty(rope, desc, lexer, style, &mut dirty_lines)
    }

    fn refresh(
        &mut self,
        run: Range<usize>,
        lexer: &impl LineTokenizer,
        style: &impl Fn(Kind) -> Decoration,
        add: &mut RangeSetBuilder<Decoration>,
    ) -> usize {
        let mut state = if run.start == 0 {
            0
        } else {
            self.states[run.start - 1]
        };
        let mut line = run.start;
        while line < self.states.len() {
            let offset = self.rope.line_start_byte(line).unwrap_or_default();
            let text = self.rope.line_text(line).unwrap_or_default();
            state = lexer.tokenize_line(&text, state, &mut |r, k| {
                if !r.is_empty() && text.get(r.clone()).is_some() {
                    let value = style(k);
                    if value.is_point() {
                        add.add_point(offset + r.start, value);
                    } else {
                        add.add(offset + r.start, offset + r.end, value);
                    }
                }
            });
            let prev = std::mem::replace(&mut self.states[line], state);
            line += 1;
            if line >= run.end && state == prev {
                break;
            }
        }
        line
    }
}

/// Built-in Fret lexer. Low states encode nested block depth, high states raw string fences.
#[derive(Debug, Default, Clone, Copy)]
pub struct FretTokenizer;
const RAW: u64 = 1 << 63;

impl FretTokenizer {
    /// Default dark-surface palette. Hosts can supply a custom palette to the cache.
    pub fn decoration(kind: Kind) -> Decoration {
        let (r, g, b) = match kind {
            Kind::Keyword | Kind::Directive => (213, 160, 255),
            Kind::Type => (115, 205, 255),
            Kind::TokenRef => (117, 224, 215),
            Kind::String => (171, 219, 137),
            Kind::Number => (255, 190, 128),
            Kind::Comment => (151, 166, 181),
            Kind::Operator | Kind::Punctuation => (190, 205, 229),
            Kind::Identifier => (229, 235, 245),
            Kind::DiagnosticError => {
                return Decoration::wavy_underline(Color::from_srgb8(255, 100, 110, 255));
            }
            Kind::DiagnosticWarning => {
                return Decoration::wavy_underline(Color::from_srgb8(255, 199, 90, 255));
            }
        };
        Decoration::syntax(Color::from_srgb8(r, g, b, 255))
    }
}

fn name(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn keyword(s: &str) -> bool {
    matches!(
        s,
        "true"
            | "false"
            | "null"
            | "let"
            | "if"
            | "else"
            | "match"
            | "for"
            | "in"
            | "when"
            | "as"
            | "part"
            | "export"
            | "override"
            | "slot"
            | "fill"
            | "on"
            | "set"
            | "emit"
            | "provide"
            | "consume"
            | "command_context"
            | "import"
            | "from"
            | "enum"
            | "struct"
            | "type"
            | "const"
            | "context"
            | "fn"
            | "tokens"
            | "theme"
            | "extern"
            | "action"
            | "bus"
            | "state"
            | "state_scope"
            | "computed"
            | "skin"
            | "component"
            | "keyframes"
            | "choreography"
            | "wraps"
            | "key"
            | "using"
            | "write_intent"
            | "event"
            | "inout"
            | "out"
            | "readonly"
            | "at"
            | "cue"
            | "extends"
            | "handoff"
            | "keymap"
            | "mask"
            | "package"
            | "play"
            | "secret"
            | "to"
            | "transition"
    )
}

fn pseudo_state(s: &str) -> bool {
    matches!(
        s,
        "hover"
            | "pressed"
            | "focused"
            | "focus_visible"
            | "disabled"
            | "readonly"
            | "rtl"
            | "selected"
            | "checked"
            | "indeterminate"
            | "open"
            | "active"
            | "dragging"
            | "drop_target"
            | "invalid"
            | "high_contrast"
            | "reduced_motion"
            | "first_item"
            | "last_item"
    )
}

// A format literal is one token. A bit per delimiter distinguishes interpolation
// from nested groups. A zero frame over an expression resumes format text.
const FORMAT: u64 = 1 << 62;
const STACK_MASK: u64 = (1 << 44) - 1;
const COOKED: u64 = 1;
const COMMENT: u64 = 2;
const FENCE: u64 = 3;

fn format_string(b: &[u8], i: &mut usize, state: &mut u64) -> Kind {
    let (mut stack, mut mode, mut depth) = if *state == 0 {
        *i += 2;
        (1, 0, 0)
    } else {
        (
            *state & STACK_MASK,
            (*state >> 44) & 3,
            (*state >> 46) & 0xffff,
        )
    };
    while *i < b.len() {
        let tail = &b[*i..];
        let c = tail[0];
        *i += 1;
        match mode {
            COOKED => match c {
                b'\\' => *i += usize::from(*i < b.len()),
                b'"' => mode = 0,
                _ => {}
            },
            FENCE => {
                if c == b'"'
                    && tail
                        .get(1..1 + depth as usize)
                        .is_some_and(|s| s.iter().all(|&c| c == b'#'))
                {
                    *i += depth as usize;
                    mode = 0;
                    depth = 0;
                }
            }
            COMMENT => {
                if tail.starts_with(b"/*") {
                    depth += 1;
                    *i += 1;
                } else if tail.starts_with(b"*/") {
                    depth -= 1;
                    *i += 1;
                    if depth == 0 {
                        mode = 0;
                    }
                }
            }
            _ if stack == 1 || stack & 1 == 0 => match c {
                b'\\' => *i += usize::from(*i < b.len()),
                b'{' | b'}' if tail.get(1) == Some(&c) => *i += 1,
                b'{' => stack = (stack << 1) | 1,
                b'"' => {
                    stack >>= 1;
                    if stack == 0 {
                        break;
                    }
                }
                _ => {}
            },
            _ if tail.starts_with(b"//") => *i = b.len(),
            _ if tail.starts_with(b"/*") => {
                mode = COMMENT;
                depth = 1;
                *i += 1;
            }
            _ if tail.starts_with(b"f\"") => {
                stack <<= 1;
                *i += 1;
            }
            _ if c == b'r' && raw_fence(tail).is_some() => {
                mode = FENCE;
                depth = raw_fence(tail).unwrap_or_default() as u64;
                *i += depth as usize + 1;
            }
            _ => match c {
                b'"' => mode = COOKED,
                b'(' | b'[' | b'{' => stack = (stack << 1) | 1,
                b')' | b']' | b'}' => stack >>= 1,
                _ if name(c) => {
                    while b.get(*i).is_some_and(|&c| name(c)) {
                        *i += 1;
                    }
                }
                _ => {}
            },
        }
        if stack > STACK_MASK || depth > 0xffff {
            *state = 0;
            *i = b.len();
            return Kind::DiagnosticError;
        }
    }
    *state = if stack == 0 {
        0
    } else {
        FORMAT | stack | (mode << 44) | (depth << 46)
    };
    Kind::String
}

fn raw_fence(tail: &[u8]) -> Option<usize> {
    let rest = tail.strip_prefix(b"r")?;
    let n = rest.iter().take_while(|&&c| c == b'#').count();
    (rest.get(n) == Some(&b'"')).then_some(n)
}

fn number(line: &str, i: &mut usize) -> Kind {
    let b = line.as_bytes();
    let mut decimal = false;
    loop {
        *i += 1;
        while b.get(*i).is_some_and(u8::is_ascii_digit)
            || b.get(*i) == Some(&b'_') && b.get(*i + 1).is_some_and(u8::is_ascii_digit)
        {
            *i += 1;
        }
        if decimal || b.get(*i) != Some(&b'.') || !b.get(*i + 1).is_some_and(u8::is_ascii_digit) {
            break;
        }
        decimal = true;
        *i += 1;
    }
    if b.get(*i) == Some(&b'%') {
        *i += 1;
        return Kind::Number;
    }
    let suffix = *i;
    while b.get(*i).is_some_and(|&c| name(c)) {
        *i += 1;
    }
    match &line[suffix..*i] {
        "" | "px" | "dp" | "rem" | "vw" | "vh" | "vmin" | "vmax" | "fr" | "x" | "ms" | "s"
        | "deg" | "rad" | "turn" => Kind::Number,
        "u64" if !decimal => Kind::Number,
        _ => Kind::DiagnosticError,
    }
}

fn token_path(b: &[u8], i: &mut usize) -> Kind {
    *i += 1;
    if !b
        .get(*i)
        .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
    {
        return Kind::DiagnosticError;
    }
    while b.get(*i).is_some_and(|&c| name(c)) {
        *i += 1;
    }
    while b[*i..].starts_with(b"::")
        && b.get(*i + 2)
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
    {
        *i += 2;
        while b.get(*i).is_some_and(|&c| name(c)) {
            *i += 1;
        }
    }
    loop {
        if b.get(*i) == Some(&b'.')
            && b.get(*i + 1)
                .is_some_and(|c| c.is_ascii_lowercase() || *c == b'_')
        {
            *i += 1;
            while b.get(*i).is_some_and(|&c| name(c)) {
                *i += 1;
            }
        } else if b[*i..].starts_with(b"[\"") {
            let mut end = *i + 2;
            while end < b.len() && b[end] != b'"' {
                end += 1 + usize::from(b[end] == b'\\');
            }
            if b.get(end..end + 2) != Some(b"\"]") {
                break;
            }
            *i = end + 2;
        } else {
            break;
        }
    }
    Kind::TokenRef
}

/// Returns whether `<` at `open_byte` in `line` starts a generic type list or a
/// `...root<Capability>` slice rather than a less-than comparison operator.
pub(crate) fn is_generic_angle_open(line: &str, open_byte: usize) -> bool {
    if line.as_bytes().get(open_byte) != Some(&b'<')
        || line.as_bytes().get(open_byte + 1) == Some(&b'=')
    {
        return false;
    }
    let mut before: Vec<(&str, Kind)> = Vec::new();
    let mut next_after: Option<(&str, Kind)> = None;
    FretTokenizer.tokenize_line(line, 0, &mut |r, k| {
        if k == Kind::Comment {
            return;
        }
        if r.end <= open_byte {
            before.push((&line[r], k));
        } else if r.start > open_byte && next_after.is_none() {
            next_after = Some((&line[r], k));
        }
    });
    let Some(&(prev_text, prev_kind)) = before.last() else {
        return false;
    };
    if prev_kind == Kind::Type {
        return true;
    }
    // `...root /* trivia */ <Layout - pad>` inside node actuals `(` or `,`
    // (never list spread `[...root<lo || root>hi ? xs : ys]`).
    if prev_text == "root"
        && before.len() >= 2
        && before[before.len() - 2].0 == "..."
        && before
            .get(before.len().wrapping_sub(3))
            .is_none_or(|&(tok, _)| tok != "[")
        && next_after.is_some_and(|(_, k)| k == Kind::Type)
    {
        return true;
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScopeStage {
    None,
    ScopeHead,
    ScopeSep,
    StateReceiver,
    StateDot,
}

impl LineTokenizer for FretTokenizer {
    fn tokenize_line(
        &self,
        line: &str,
        mut state: u64,
        emit: &mut dyn FnMut(Range<usize>, Kind),
    ) -> u64 {
        let b = line.as_bytes();
        let mut i = 0;
        let mut prev_ends_value = false;
        let mut scope_stage = ScopeStage::None;
        while i < b.len() {
            let start = i;
            let c = b[i];
            let rest = &b[i..];
            let fence = raw_fence(rest);
            let mut next_ends_value = false;
            let mut next_scope = ScopeStage::None;
            let kind = if (FORMAT..RAW).contains(&state) || state == 0 && rest.starts_with(b"f\"") {
                next_ends_value = true;
                format_string(b, &mut i, &mut state)
            } else if state >= RAW || state == 0 && fence.is_some() {
                let fence = fence.unwrap_or_default();
                if state == 0 {
                    state = RAW + fence as u64;
                    i += fence + 2;
                }
                let n = (state - RAW) as usize;
                while i < b.len() {
                    i += 1;
                    if b[i - 1] == b'"'
                        && n <= b.len() - i
                        && b[i..i + n].iter().all(|&x| x == b'#')
                    {
                        i += n;
                        state = 0;
                        break;
                    }
                }
                next_ends_value = true;
                Kind::String
            } else if state > 0 || rest.starts_with(b"/*") {
                while i < b.len() {
                    if b[i..].starts_with(b"/*") {
                        state += 1;
                        i += 2;
                    } else if b[i..].starts_with(b"*/") {
                        state -= 1;
                        i += 2;
                        if state == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                emit(start..i, Kind::Comment);
                continue;
            } else if rest.starts_with(b"//") {
                i = b.len();
                emit(start..i, Kind::Comment);
                continue;
            } else if c == b'"' || c == b'\'' {
                let quote = b[i];
                i += 1;
                while i < b.len() {
                    let ch = b[i];
                    i += 1;
                    if ch == quote {
                        break;
                    }
                    if ch == b'\\' && i < b.len() {
                        i += 1;
                    }
                }
                next_ends_value = true;
                Kind::String
            } else if c.is_ascii_whitespace() {
                i += 1;
                continue;
            } else if c == b'#' {
                i += 1;
                while i < b.len() && name(b[i]) {
                    i += 1;
                }
                let hex = &b[start + 1..i];
                next_ends_value = true;
                if matches!(hex.len(), 3 | 4 | 6 | 8) && hex.iter().all(u8::is_ascii_hexdigit) {
                    Kind::Number
                } else {
                    Kind::DiagnosticError
                }
            } else if c.is_ascii_digit() {
                next_ends_value = true;
                number(line, &mut i)
            } else if c == b'$' {
                next_ends_value = true;
                token_path(b, &mut i)
            } else if rest.starts_with(b"&&") || rest.starts_with(b"||") || rest.starts_with(b"??")
            {
                i += 2;
                Kind::Operator
            } else if rest.starts_with(b"?.") {
                i += 2;
                next_ends_value = true;
                Kind::Operator
            } else if c == b'&'
                && b.get(i + 1)
                    .is_some_and(|ch| ch.is_ascii_alphabetic() || *ch == b'_')
            {
                i += 2;
                while i < b.len() && name(b[i]) {
                    i += 1;
                }
                next_ends_value = true;
                next_scope = ScopeStage::StateReceiver;
                Kind::TokenRef
            } else if c == b'.' {
                if rest.starts_with(b"...") {
                    i += 3;
                    Kind::Operator
                } else if rest.starts_with(b"..") {
                    i += 2;
                    Kind::Operator
                } else if !prev_ends_value
                    && b.get(i + 1)
                        .is_some_and(|ch| ch.is_ascii_alphabetic() || *ch == b'_')
                {
                    let upper = b[i + 1].is_ascii_uppercase();
                    i += 2;
                    while i < b.len() && name(b[i]) {
                        i += 1;
                    }
                    next_ends_value = true;
                    if upper { Kind::Type } else { Kind::TokenRef }
                } else {
                    i += 1;
                    next_scope = match scope_stage {
                        ScopeStage::StateReceiver => ScopeStage::StateDot,
                        _ => ScopeStage::None,
                    };
                    Kind::Punctuation
                }
            } else if rest.starts_with(b"::") {
                i += 2;
                if scope_stage == ScopeStage::ScopeHead {
                    next_scope = ScopeStage::ScopeSep;
                }
                Kind::Punctuation
            } else if c == b'@' || name(c) {
                i += 1;
                while i < b.len() && name(b[i]) {
                    i += 1;
                }
                if c == b'@' {
                    Kind::Directive
                } else {
                    let word = &line[start..i];
                    if word == "inout"
                        && ((b.get(i) == Some(&b'?') && !matches!(b.get(i + 1), Some(b'?' | b'.')))
                            || (b.get(i) == Some(&b'!') && b.get(i + 1) != Some(&b'=')))
                    {
                        i += 1;
                        Kind::Keyword
                    } else if scope_stage == ScopeStage::StateDot && pseudo_state(word) {
                        next_ends_value = true;
                        Kind::Keyword
                    } else if scope_stage == ScopeStage::ScopeSep {
                        next_ends_value = true;
                        next_scope = ScopeStage::StateReceiver;
                        if c.is_ascii_uppercase() {
                            Kind::Type
                        } else {
                            Kind::Identifier
                        }
                    } else if word == "scope" && b[i..].starts_with(b"::") {
                        next_ends_value = true;
                        next_scope = ScopeStage::ScopeHead;
                        Kind::Keyword
                    } else if c.is_ascii_uppercase() {
                        next_ends_value = true;
                        Kind::Type
                    } else if keyword(word) {
                        next_ends_value = matches!(word, "true" | "false" | "null");
                        Kind::Keyword
                    } else {
                        next_ends_value = true;
                        Kind::Identifier
                    }
                }
            } else {
                i += 1;
                while !line.is_char_boundary(i) {
                    i += 1;
                }
                next_ends_value = matches!(c, b')' | b']' | b'}');
                if b"{}[](),.:;".contains(&c) {
                    Kind::Punctuation
                } else {
                    Kind::Operator
                }
            };
            prev_ends_value = next_ends_value;
            scope_stage = next_scope;
            emit(start..i, kind);
        }
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokenize(source: &str) -> Vec<(String, Kind)> {
        let mut out = Vec::new();
        let mut state = 0;
        for line in source.lines() {
            state = FretTokenizer.tokenize_line(line, state, &mut |r, k| {
                out.push((line[r].to_owned(), k));
            });
        }
        assert_eq!(state, 0);
        out
    }

    #[test]
    fn highlights_adr0029_keywords_directives_sentinels_capabilities_and_state_reads() {
        let snippet = r#"@fret(1)
export component Card(
    inout? selected: RowKey?,
    inout open: Bool = state(false),
    ...root: Props<Control, Surface>,
) wraps headless::Tabs::Trigger {
    row &card(...root<Layout - pad - gap, Paint>) state_scope panel @item_group @wire(headless::Tabs::Panel)
        @theme(patch: { $pkg::Ui.bg: .transparent, ink: .inherit }) {
        export slot { title, caption = label }
        export on { press, change = updated }
        when .first_item || &card.hover || scope::panel.focused || scope::panel.pressed {
            radius: .concentric
            bg: .transparent
        } else when .last_item {
            radius: .parent_radius
            color: .inherit
        }
        when model.hover || scope.panel.focused {
            opacity: 0.5
        }
    }
}
"#;
        let tokens = tokenize(snippet);
        let has = |text: &str, kind: Kind| tokens.iter().any(|(t, k)| t == text && *k == kind);

        // Keywords
        for kw in [
            "export",
            "component",
            "inout?",
            "inout",
            "state",
            "wraps",
            "state_scope",
            "slot",
            "on",
            "when",
            "else",
            "scope",
        ] {
            assert!(has(kw, Kind::Keyword), "missing keyword `{kw}`: {tokens:?}");
        }

        // Directives
        for dir in ["@fret", "@item_group", "@wire", "@theme"] {
            assert!(
                has(dir, Kind::Directive),
                "missing directive `{dir}`: {tokens:?}"
            );
        }

        // Dot-members / sentinels
        for sentinel in [
            ".first_item",
            ".last_item",
            ".concentric",
            ".parent_radius",
            ".inherit",
            ".transparent",
        ] {
            assert!(
                has(sentinel, Kind::TokenRef),
                "missing dot sentinel `{sentinel}`: {tokens:?}"
            );
        }

        // Token paths & handles
        assert!(has("$pkg::Ui.bg", Kind::TokenRef));
        assert!(has("&card", Kind::TokenRef));

        // Capability aliases & exclusion operator
        for ty in [
            "Props", "Control", "Surface", "Layout", "Paint", "Tabs", "Trigger", "Panel",
        ] {
            assert!(has(ty, Kind::Type), "missing type `{ty}`: {tokens:?}");
        }
        assert!(has("...", Kind::Operator));
        assert!(has("-", Kind::Operator));

        // Handle and scope pseudo-state reads vs ordinary field access
        assert!(has("hover", Kind::Keyword));
        assert!(has("focused", Kind::Keyword));
        assert!(has("pressed", Kind::Keyword));
        // `model.hover` must still highlight `hover` as a normal identifier.
        let model_idx = tokens
            .iter()
            .position(|(t, k)| t == "model" && *k == Kind::Identifier)
            .expect("model identifier");
        assert_eq!(tokens[model_idx + 1], (".".to_owned(), Kind::Punctuation));
        assert_eq!(
            tokens[model_idx + 2],
            ("hover".to_owned(), Kind::Identifier)
        );
        // `scope.panel.focused` (dot, not `scope::`) is ordinary field access, not state_scope.
        let dot_scope_idx = tokens
            .iter()
            .position(|(t, k)| t == "scope" && *k == Kind::Identifier)
            .expect("ordinary scope field receiver");
        assert_eq!(
            tokens[dot_scope_idx + 1],
            (".".to_owned(), Kind::Punctuation)
        );
        assert_eq!(
            tokens[dot_scope_idx + 4],
            ("focused".to_owned(), Kind::Identifier)
        );
    }

    #[test]
    fn scope_argument_key_stays_identifier_outside_scope_reads() {
        let tokens = tokenize("row @focus(scope: .trap)");
        assert!(
            tokens
                .iter()
                .any(|(t, k)| t == "scope" && *k == Kind::Identifier),
            "{tokens:?}"
        );
        assert!(
            tokens
                .iter()
                .any(|(t, k)| t == ".trap" && *k == Kind::TokenRef),
            "{tokens:?}"
        );
    }

    #[test]
    fn compound_operators_precede_handles_and_dot_members_and_root_angles_are_token_aware() {
        use crate::{FretGrammar, LanguageGrammar, find_matching_bracket};

        // `a&&b` must NOT swallow `&b` as a handle TokenRef.
        let and_tokens = tokenize("a&&b");
        assert_eq!(
            and_tokens,
            vec![
                ("a".to_owned(), Kind::Identifier),
                ("&&".to_owned(), Kind::Operator),
                ("b".to_owned(), Kind::Identifier),
            ]
        );

        // `(ok&&f"{name ?? "/*"}" == s)` must lex format string cleanly without stealing `&f`.
        let fmt_line = r#"(ok&&f"{name ?? "/*"}" == s)"#;
        let fmt_tokens = tokenize(fmt_line);
        assert!(
            fmt_tokens
                .iter()
                .any(|(t, k)| t == r#"f"{name ?? "/*"}""# && *k == Kind::String),
            "{fmt_tokens:?}"
        );
        assert!(
            fmt_tokens
                .iter()
                .any(|(t, k)| t == "&&" && *k == Kind::Operator),
            "{fmt_tokens:?}"
        );

        // `inventory_view?.cells` must lex `?.` as Operator and `cells` as Identifier.
        let opt_tokens = tokenize("inventory_view?.cells");
        assert_eq!(
            opt_tokens,
            vec![
                ("inventory_view".to_owned(), Kind::Identifier),
                ("?.".to_owned(), Kind::Operator),
                ("cells".to_owned(), Kind::Identifier),
            ]
        );

        // Root capability angles with trivia match; list-spread comparisons do NOT match.
        let root_caps = "row(...root /* caps */ <Layout - pad>)";
        let open = root_caps.find('<').unwrap();
        let close = root_caps.find('>').unwrap();
        let rope = Rope::from(root_caps);
        assert_eq!(find_matching_bracket(&rope, open, 64), Some(close));
        assert_eq!(FretGrammar.matching_bracket(&rope, open, 64), Some(close));

        let list_cmp = "[...root<lo || root>hi ? xs : ys]";
        let cmp_open = list_cmp.find('<').unwrap();
        let cmp_rope = Rope::from(list_cmp);
        assert_eq!(find_matching_bracket(&cmp_rope, cmp_open, 64), None);
        assert_eq!(FretGrammar.matching_bracket(&cmp_rope, cmp_open, 64), None);
    }
}
