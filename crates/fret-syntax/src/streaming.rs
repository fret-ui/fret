//! Opt-in completion of untrusted, progressive `@fret(1)` prefixes.
//!
//! Each call uses the canonical lexer and at most three module parses. Recovery
//! cuts at CST statement/argument boundaries, never by repeatedly parsing every
//! shorter prefix. Work and storage are linear in the admitted input size, with
//! the same byte, token, error, and depth ceilings as [`ParseLimits::default`].
//! Complete valid modules are returned byte-for-byte, including their trivia.

use crate::{
    DiagnosticCode as D, GreenElement, GreenNode, Parse, ParseLimits, SyntaxKind as K, lexer,
    parse, revision,
};

const EMPTY_MODULE: &str = "@fret(1)\n";
const MAX_PARSES: usize = 3;

/// Source provenance of a retained component or node.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct StreamingOpenSpan {
    /// `Component` or `Node`, using the canonical CST kinds.
    pub kind: K,
    /// Original UTF-8 byte offset, including visibility on declarations.
    pub start_byte: usize,
    /// Exclusive original byte offset, capped at the retained prefix for open nodes.
    pub end_byte: usize,
    /// Whether the last significant token was present in the input.
    pub closed: bool,
}

impl Default for StreamingOpenSpan {
    fn default() -> Self {
        Self {
            kind: K::Node,
            start_byte: 0,
            end_byte: 0,
            closed: false,
        }
    }
}

/// A strict-parseable snapshot of a possibly incomplete module.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct StreamingPrefix {
    /// Complete source suitable for the strict module parser.
    pub source: String,
    /// UTF-8 boundary in the input. `source` starts with `input[..safe_len]`.
    pub safe_len: usize,
    /// Synthesized `)`, `]`, and `}` only; quotes are not counted.
    pub auto_closed_delimiters: usize,
    /// A retained argument contains a string closed by prefix completion.
    pub trailing_text_streaming: bool,
    /// Retained nodes, in source order, including finalized nodes.
    pub open_spans: Vec<StreamingOpenSpan>,
    /// Some bytes from the end of the input were discarded.
    pub truncated_tail: bool,
    /// Work done while preparing this snapshot.
    pub stats: StreamingPrefixStats,
}

/// Work submitted to the canonical lexer and module parser for one prefix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct StreamingPrefixStats {
    /// Number of candidate module parses (`0..=3`).
    pub parse_attempts: usize,
    /// Total source bytes across lexical completion passes and candidate parses.
    pub scanned_bytes: usize,
    /// Green tree elements visited to collect metadata from the accepted parse.
    pub metadata_elements: usize,
}

impl Default for StreamingPrefix {
    fn default() -> Self {
        Self {
            source: EMPTY_MODULE.to_owned(),
            safe_len: 0,
            auto_closed_delimiters: 0,
            trailing_text_streaming: false,
            open_spans: Vec::new(),
            truncated_tail: false,
            stats: StreamingPrefixStats::default(),
        }
    }
}

/// Prepares a prefix without relaxing the complete-file parser.
///
/// Missing or unsupported headers, oversized input, or unrecoverable prefixes yield
/// the minimal valid module `@fret(1)\n`. Cooked string arguments may be closed
/// early, but incomplete escapes are omitted and unfinished format interpolations
/// are cut before their opening `{`. No alternate language grammar is used.
#[must_use]
pub fn prepare_streaming_prefix(prefix: &str) -> StreamingPrefix {
    let limits = ParseLimits::default();
    let mut stats = StreamingPrefixStats::default();
    if prefix.len() > limits.max_bytes as usize {
        return empty(prefix, stats);
    }
    let mut retained = prefix.len();
    for _ in 0..MAX_PARSES {
        stats.scanned_bytes += retained;
        let Some(candidate) = complete_lexically(&prefix[..retained], limits) else {
            break;
        };
        stats.scanned_bytes += candidate.source.len();
        stats.parse_attempts += 1;
        let parsed = parse(&candidate.source);
        if parsed.is_ok() {
            let mut prepared = StreamingPrefix {
                truncated_tail: candidate.safe_len < prefix.len(),
                source: candidate.source,
                safe_len: candidate.safe_len,
                auto_closed_delimiters: candidate.delimiters,
                trailing_text_streaming: false,
                open_spans: Vec::new(),
                stats,
            };
            prepared.collect_metadata(parsed.root().green(), 0, candidate.live_string, false);
            return prepared;
        }
        let Some(cut) = recovery_cut(&parsed, candidate.safe_len) else {
            break;
        };
        if cut >= retained || !prefix.is_char_boundary(cut) {
            break;
        }
        retained = cut;
    }
    empty(prefix, stats)
}

fn empty(prefix: &str, stats: StreamingPrefixStats) -> StreamingPrefix {
    StreamingPrefix {
        truncated_tail: !prefix.is_empty(),
        stats,
        ..StreamingPrefix::default()
    }
}

struct Candidate {
    source: String,
    safe_len: usize,
    delimiters: usize,
    live_string: Option<usize>,
}

fn complete_lexically(prefix: &str, limits: ParseLimits) -> Option<Candidate> {
    let mut lexed = lexer::lex(prefix, limits);
    let header = revision::inspect(prefix, &mut lexed, limits, true)?;
    if prefix.get(header.revision.start as usize..header.revision.end as usize)? != "1" {
        return None;
    }
    let string = lexed.tokens.iter().rev().find(|token| {
        token.kind == K::ErrorToken
            && token.range.end as usize == prefix.len()
            && prefix[token.range.start as usize..].starts_with('"')
            && lexed.diagnostics.iter().any(|diagnostic| {
                diagnostic.code == D::UnterminatedString
                    && diagnostic.range.start == token.range.start
            })
    });
    let mut cut = lexed
        .diagnostics
        .iter()
        .filter(|diagnostic| {
            diagnostic.code != D::UnterminatedString
                || (diagnostic.range.start as usize != prefix.len()
                    && !string.is_some_and(|token| token.range.start == diagnostic.range.start))
        })
        .map(|diagnostic| diagnostic.range.start as usize)
        .min()
        .map_or(prefix.len(), |start| {
            let token_start = lexed
                .tokens
                .iter()
                .find(|token| {
                    token.range.start as usize <= start && start < token.range.end as usize
                })
                .map_or(start, |token| token.range.start as usize);
            if string.is_some_and(|token| token.range.start as usize == token_start) {
                // A control immediately after an escape leaves a dangling backslash.
                let backslashes = prefix.as_bytes()[token_start..start]
                    .iter()
                    .rev()
                    .take_while(|&&byte| byte == b'\\')
                    .count();
                start - backslashes % 2
            } else {
                token_start
            }
        });
    let mut stack = Vec::new();
    for token in &lexed.tokens {
        if token.range.start as usize >= cut || token.kind == K::Eof {
            break;
        }
        if let Some(close) = token.kind.closer() {
            stack.push((close, token.range.start as usize));
        } else if token.kind.is_closer() {
            if stack.last().map(|entry| entry.0) != Some(token.kind) {
                cut = token.range.start as usize;
                break;
            }
            stack.pop();
        }
    }
    if let Some(index) = stack.iter().position(|entry| entry.0 == K::InterpClose) {
        cut = stack[index].1;
        stack.truncate(index);
    }
    let mut source = prefix.get(..cut)?.to_owned();
    let format_start = stack
        .last()
        .and_then(|&(kind, start)| (kind == K::FmtClose).then_some(start));
    let live_string = string
        .filter(|token| (token.range.start as usize) < cut)
        .map(|token| token.range.start as usize);
    if live_string.is_some() {
        source.push('"');
    }
    let mut delimiters = 0;
    if !stack.is_empty() {
        if format_start.is_none() {
            source.push('\n');
        }
        for (close, _) in stack.into_iter().rev() {
            match close {
                K::FmtClose => {
                    source.push('"');
                    source.push('\n');
                }
                K::RParen => {
                    source.push(')');
                    delimiters += 1;
                }
                K::RBracket => {
                    source.push(']');
                    delimiters += 1;
                }
                K::RBrace => {
                    source.push('}');
                    delimiters += 1;
                }
                _ => return None,
            }
        }
    }
    if source.len() > limits.max_bytes as usize {
        return None;
    }
    Some(Candidate {
        source,
        safe_len: cut,
        delimiters,
        live_string: live_string.or(format_start),
    })
}

fn recovery_cut(parsed: &Parse, retained: usize) -> Option<usize> {
    let diagnostic = parsed
        .diagnostics()
        .iter()
        .min_by_key(|diagnostic| diagnostic.range.start)?;
    let position = diagnostic.range.start;
    let mut cut = None;
    let mut pending = vec![(parsed.root(), None)];
    while let Some((node, parent_cut)) = pending.pop() {
        let range = node.range();
        if range.start > position || range.end < position {
            continue;
        }
        let boundary = if removable(node.kind()) && (range.start as usize) < retained {
            Some(range.start as usize)
        } else {
            parent_cut
        };
        if boundary.is_some() {
            cut = boundary;
        }
        let children: Vec<_> = node.children().collect();
        pending.extend(children.into_iter().rev().map(|child| (child, boundary)));
    }
    cut
}

fn removable(kind: K) -> bool {
    matches!(
        kind,
        K::Import
            | K::Reexport
            | K::Enum
            | K::EnumCase
            | K::Struct
            | K::Field
            | K::TypeAlias
            | K::ConstDecl
            | K::ContextDecl
            | K::FnDecl
            | K::FnParam
            | K::Tokens
            | K::TokenField
            | K::TokenGroup
            | K::Theme
            | K::ThemeField
            | K::ThemeGroup
            | K::Extern
            | K::Action
            | K::BusDecl
            | K::State
            | K::Computed
            | K::Let
            | K::PureAlias
            | K::Skin
            | K::SkinParam
            | K::SkinSpread
            | K::PartSkin
            | K::Property
            | K::ModOverride
            | K::ModPart
            | K::WhenBlock
            | K::WhenElse
            | K::SkinMatch
            | K::StateScope
            | K::ThemePatchEntry
            | K::Keyframes
            | K::Frame
            | K::Choreo
            | K::Edge
            | K::Track
            | K::Keymap
            | K::Component
            | K::Param
            | K::Event
            | K::Out
            | K::Node
            | K::Actual
            | K::RootSpread
            | K::PartSpec
            | K::OverridePart
            | K::ExportPart
            | K::ExportPartGroup
            | K::ExportOnGroup
            | K::ExportOn
            | K::ExportSlotGroup
            | K::ExportSlot
            | K::FillSlot
            | K::Slot
            | K::IfNode
            | K::ElseNode
            | K::MatchNode
            | K::NodeArm
            | K::ForNode
            | K::Provide
            | K::Consume
            | K::On
            | K::Directive
            | K::DirectiveAttachment
            | K::DeclSuffix
            | K::MaxDepth
            | K::Arg
            | K::ListSpread
            | K::RecordField
            | K::RecordSpread
            | K::ValueArm
            | K::ErrorNode
    )
}

impl StreamingPrefix {
    // The successful parser bounds CST height. Visit each green element once
    // and carry its last significant byte up to its parent.
    fn collect_metadata(
        &mut self,
        node: &GreenNode,
        start: usize,
        live_string: Option<usize>,
        in_argument: bool,
    ) -> Option<usize> {
        let kind = node.kind();
        let in_argument = in_argument || matches!(kind, K::Actual | K::Arg);
        if in_argument
            && live_string == Some(start)
            && matches!(kind, K::LiteralExpr | K::FmtString)
        {
            self.trailing_text_streaming = true;
        }
        let index = matches!(kind, K::Component | K::Node).then(|| {
            let index = self.open_spans.len();
            self.open_spans.push(StreamingOpenSpan {
                kind,
                start_byte: start,
                end_byte: start,
                closed: false,
            });
            index
        });
        self.stats.metadata_elements += node.children().len();
        let mut offset = start;
        let mut significant_end = None;
        for child in node.children() {
            let end = offset + child.text_len() as usize;
            let child_end = match child {
                GreenElement::Node(child) => {
                    self.collect_metadata(child, offset, live_string, in_argument)
                }
                GreenElement::Token(token) => (!token.kind.is_trivia()).then_some(end),
            };
            significant_end = child_end.or(significant_end);
            offset = end;
        }
        if let Some(index) = index {
            let end = significant_end.unwrap_or(offset);
            let span = &mut self.open_spans[index];
            span.closed = end <= self.safe_len;
            span.end_byte = end.min(self.safe_len);
        }
        significant_end
    }
}
