//! CST-backed LSP semantic token classification for `@fret(1)` modules.
use fret_syntax::{
    SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken,
    ast::{self, AstNode},
};
use fret_tooling::{ByteSpan, Source, semantic::DocumentIndex};
use tower_lsp_server::ls_types::{
    SemanticToken, SemanticTokenModifier, SemanticTokenType, SemanticTokens, SemanticTokensLegend,
};

use crate::syntax::{bytes, split_headless_path};

pub(crate) const TOKEN_TYPES: &[SemanticTokenType] = &[
    SemanticTokenType::NAMESPACE,      // 0
    SemanticTokenType::TYPE,           // 1
    SemanticTokenType::CLASS,          // 2
    SemanticTokenType::ENUM,           // 3
    SemanticTokenType::STRUCT,         // 4
    SemanticTokenType::TYPE_PARAMETER, // 5
    SemanticTokenType::PARAMETER,      // 6
    SemanticTokenType::VARIABLE,       // 7
    SemanticTokenType::PROPERTY,       // 8
    SemanticTokenType::ENUM_MEMBER,    // 9
    SemanticTokenType::EVENT,          // 10
    SemanticTokenType::FUNCTION,       // 11
    SemanticTokenType::DECORATOR,      // 12
    SemanticTokenType::KEYWORD,        // 13
    SemanticTokenType::STRING,         // 14
    SemanticTokenType::NUMBER,         // 15
    SemanticTokenType::COMMENT,        // 16
    SemanticTokenType::OPERATOR,       // 17
];

pub(crate) const TOKEN_MODIFIERS: &[SemanticTokenModifier] = &[
    SemanticTokenModifier::DECLARATION,     // bit 0
    SemanticTokenModifier::READONLY,        // bit 1
    SemanticTokenModifier::MODIFICATION,    // bit 2
    SemanticTokenModifier::DEPRECATED,      // bit 3
    SemanticTokenModifier::DEFAULT_LIBRARY, // bit 4
];

const TY_NAMESPACE: u32 = 0;
const TY_TYPE: u32 = 1;
const TY_CLASS: u32 = 2;
const TY_ENUM: u32 = 3;
const TY_STRUCT: u32 = 4;
const TY_TYPE_PARAM: u32 = 5;
const TY_PARAMETER: u32 = 6;
const TY_VARIABLE: u32 = 7;
const TY_PROPERTY: u32 = 8;
const TY_ENUM_MEMBER: u32 = 9;
const TY_EVENT: u32 = 10;
const TY_FUNCTION: u32 = 11;
const TY_DECORATOR: u32 = 12;
const TY_KEYWORD: u32 = 13;
const TY_STRING: u32 = 14;
const TY_NUMBER: u32 = 15;
const TY_COMMENT: u32 = 16;
const TY_OPERATOR: u32 = 17;

const MOD_DECLARATION: u32 = 1 << 0;
const MOD_READONLY: u32 = 1 << 1;
const MOD_MODIFICATION: u32 = 1 << 2;
const MOD_DEFAULT_LIBRARY: u32 = 1 << 4;

pub(crate) fn legend() -> SemanticTokensLegend {
    SemanticTokensLegend {
        token_types: TOKEN_TYPES.to_vec(),
        token_modifiers: TOKEN_MODIFIERS.to_vec(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RawToken {
    start: usize,
    end: usize,
    token_type: u32,
    modifiers: u32,
}

pub(crate) fn full(doc: &DocumentIndex, source: &Source) -> SemanticTokens {
    encode_range(
        doc,
        source,
        ByteSpan {
            start: 0,
            end: source.text().len(),
        },
    )
}

pub(crate) fn in_range(doc: &DocumentIndex, source: &Source, visible: ByteSpan) -> SemanticTokens {
    encode_range(doc, source, visible)
}

fn encode_range(doc: &DocumentIndex, source: &Source, visible: ByteSpan) -> SemanticTokens {
    let mut raw = Vec::new();
    let root = doc.parse().root();
    collect_node(&root, visible, &mut raw);
    raw.sort_by_key(|token| (token.start, token.end));

    // Split multi-line tokens into single-line UTF-16 spans and discard overlaps.
    let text = source.text();
    let mut data = Vec::with_capacity(raw.len());
    let mut prev_line = 0u32;
    let mut prev_start = 0u32;
    let mut last_end = 0usize;

    for token in raw {
        if token.start >= token.end || token.start < last_end || token.end > text.len() {
            continue;
        }
        let Some(slice) = text.get(token.start..token.end) else {
            continue;
        };
        last_end = token.end;
        let mut line_offset = token.start;
        for segment in slice.split_inclusive('\n') {
            let trimmed = segment.trim_end_matches(['\r', '\n']);
            if !trimmed.is_empty() {
                let seg_start = line_offset;
                let seg_end = line_offset + trimmed.len();
                if seg_end > visible.start
                    && seg_start < visible.end
                    && let Some(pos) = source.position(seg_start)
                    && let (Ok(line), Ok(start)) =
                        (u32::try_from(pos.line), u32::try_from(pos.character))
                {
                    let length = trimmed.encode_utf16().count() as u32;
                    if length > 0 {
                        let delta_line = line.saturating_sub(prev_line);
                        let delta_start = if delta_line == 0 {
                            start.saturating_sub(prev_start)
                        } else {
                            start
                        };
                        data.push(SemanticToken {
                            delta_line,
                            delta_start,
                            length,
                            token_type: token.token_type,
                            token_modifiers_bitset: token.modifiers,
                        });
                        prev_line = line;
                        prev_start = start;
                    }
                }
            }
            line_offset += segment.len();
        }
    }

    SemanticTokens {
        result_id: None,
        data,
    }
}

fn push(out: &mut Vec<RawToken>, span: ByteSpan, token_type: u32, modifiers: u32) {
    if span.start < span.end {
        out.push(RawToken {
            start: span.start,
            end: span.end,
            token_type,
            modifiers,
        });
    }
}

fn push_tok(out: &mut Vec<RawToken>, token: &SyntaxToken, token_type: u32, modifiers: u32) {
    push(out, bytes(token.range()), token_type, modifiers);
}

fn emit_headless_path(out: &mut Vec<RawToken>, name: &ast::Name) {
    let seg_count = name.segments().count();
    let is_headless = name
        .segments()
        .next()
        .is_some_and(|tok| tok.text() == "headless");
    let mut seg_idx = 0usize;
    for el in name.syntax().children_with_tokens() {
        match el {
            SyntaxElement::Token(tok) if tok.kind() == K::Ident => {
                if is_headless {
                    match seg_idx {
                        0 => push_tok(out, &tok, TY_NAMESPACE, MOD_DEFAULT_LIBRARY),
                        1 => push_tok(out, &tok, TY_TYPE, MOD_DEFAULT_LIBRARY),
                        2 => push_tok(out, &tok, TY_ENUM_MEMBER, MOD_DEFAULT_LIBRARY),
                        _ => push_tok(out, &tok, TY_TYPE, 0),
                    }
                } else {
                    let ty = if seg_idx + 1 < seg_count {
                        TY_NAMESPACE
                    } else {
                        TY_TYPE
                    };
                    push_tok(out, &tok, ty, 0);
                }
                seg_idx += 1;
            }
            SyntaxElement::Token(tok)
                if matches!(tok.kind(), K::LineComment | K::DocComment | K::BlockComment) =>
            {
                push_tok(out, &tok, TY_COMMENT, 0);
            }
            SyntaxElement::Node(child) => {
                collect_node(
                    &child,
                    ByteSpan {
                        start: 0,
                        end: usize::MAX,
                    },
                    out,
                );
            }
            _ => {}
        }
    }
}

fn collect_wire_payload(node: &SyntaxNode, visible: ByteSpan, out: &mut Vec<RawToken>) {
    let span = bytes(node.range());
    if span.end <= visible.start || span.start >= visible.end {
        return;
    }
    if node.kind() == K::Name
        && let Some(name) = ast::Name::cast(node.clone())
        && split_headless_path(&crate::syntax::path(&name)).is_some()
    {
        emit_headless_path(out, &name);
        return;
    }
    for el in node.children_with_tokens() {
        match el {
            SyntaxElement::Node(child) => collect_wire_payload(&child, visible, out),
            SyntaxElement::Token(tok) => classify_token(&tok, node, out),
        }
    }
}

fn emit_ref_tokens(out: &mut Vec<RawToken>, node: &SyntaxNode, decl: bool) {
    let mods = if decl { MOD_DECLARATION } else { 0 };
    let mut pending_amp: Option<ByteSpan> = None;
    for el in node.children_with_tokens() {
        match el {
            SyntaxElement::Token(tok) if tok.kind() == K::Amp => {
                if let Some(span) = pending_amp.replace(bytes(tok.range())) {
                    push(out, span, TY_VARIABLE, mods);
                }
            }
            SyntaxElement::Token(tok) if tok.kind() == K::Ident => {
                let tok_span = bytes(tok.range());
                if let Some(amp) = pending_amp.take() {
                    if amp.end == tok_span.start {
                        push(
                            out,
                            ByteSpan {
                                start: amp.start,
                                end: tok_span.end,
                            },
                            TY_VARIABLE,
                            mods,
                        );
                    } else {
                        push(out, amp, TY_VARIABLE, mods);
                        push(out, tok_span, TY_VARIABLE, mods);
                    }
                } else {
                    push(out, tok_span, TY_VARIABLE, mods);
                }
            }
            SyntaxElement::Token(tok) => {
                if let Some(amp) = pending_amp.take() {
                    push(out, amp, TY_VARIABLE, mods);
                }
                classify_token(&tok, node, out);
            }
            SyntaxElement::Node(child) => {
                if let Some(amp) = pending_amp.take() {
                    push(out, amp, TY_VARIABLE, mods);
                }
                collect_node(
                    &child,
                    ByteSpan {
                        start: 0,
                        end: usize::MAX,
                    },
                    out,
                );
            }
        }
    }
    if let Some(amp) = pending_amp {
        push(out, amp, TY_VARIABLE, mods);
    }
}

fn emit_property_tokens(out: &mut Vec<RawToken>, node: &SyntaxNode) {
    fn walk(node: &SyntaxNode, out: &mut Vec<RawToken>, pending: &mut Option<ByteSpan>) {
        for el in node.children_with_tokens() {
            match el {
                SyntaxElement::Node(child) => walk(&child, out, pending),
                SyntaxElement::Token(tok) => match tok.kind() {
                    K::LineComment | K::DocComment | K::BlockComment => {
                        if let Some(span) = pending.take() {
                            push(out, span, TY_PROPERTY, 0);
                        }
                        push_tok(out, &tok, TY_COMMENT, 0);
                    }
                    K::Whitespace | K::Newline => {
                        if let Some(span) = pending.take() {
                            push(out, span, TY_PROPERTY, 0);
                        }
                    }
                    _ => {
                        let span = bytes(tok.range());
                        match pending {
                            Some(cur) if cur.end == span.start => cur.end = span.end,
                            Some(cur) => {
                                push(out, *cur, TY_PROPERTY, 0);
                                *pending = Some(span);
                            }
                            None => *pending = Some(span),
                        }
                    }
                },
            }
        }
    }
    let mut pending = None;
    walk(node, out, &mut pending);
    if let Some(span) = pending {
        push(out, span, TY_PROPERTY, 0);
    }
}

fn emit_node_comments_and_idents(
    out: &mut Vec<RawToken>,
    node: &SyntaxNode,
    ident_type: u32,
    ident_mods: u32,
) {
    for el in node.children_with_tokens() {
        match el {
            SyntaxElement::Token(tok) if tok.kind() == K::Ident => {
                push_tok(out, &tok, ident_type, ident_mods);
            }
            SyntaxElement::Token(tok) => classify_token(&tok, node, out),
            SyntaxElement::Node(child) => {
                emit_node_comments_and_idents(out, &child, ident_type, ident_mods);
            }
        }
    }
}

fn is_capability_alias(name: &str) -> bool {
    matches!(
        name,
        "Control"
            | "Surface"
            | "Layout"
            | "Paint"
            | "Composite"
            | "Typography"
            | "Transform"
            | "Motion"
            | "A11y"
            | "Hit"
    )
}

fn is_adr0029_sentinel(name: &str) -> bool {
    matches!(
        name,
        "concentric"
            | "parent_radius"
            | "inherit"
            | "transparent"
            | "first_item"
            | "last_item"
            | "hover"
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
    )
}

fn collect_node(node: &SyntaxNode, visible: ByteSpan, out: &mut Vec<RawToken>) {
    let span = bytes(node.range());
    if span.end <= visible.start || span.start >= visible.end {
        return;
    }

    match node.kind() {
        K::FretHeader => {
            for el in node.children_with_tokens() {
                if let SyntaxElement::Token(tok) = el {
                    match tok.kind() {
                        K::At | K::Ident => push_tok(out, &tok, TY_DECORATOR, MOD_DEFAULT_LIBRARY),
                        K::NumCandidate => push_tok(out, &tok, TY_NUMBER, 0),
                        K::LineComment | K::DocComment | K::BlockComment => {
                            push_tok(out, &tok, TY_COMMENT, 0)
                        }
                        _ => {}
                    }
                }
            }
            return;
        }
        K::WrapsClause => {
            for el in node.children_with_tokens() {
                match el {
                    SyntaxElement::Token(tok)
                        if tok.kind() == K::Ident && tok.text() == "wraps" =>
                    {
                        push_tok(out, &tok, TY_KEYWORD, 0);
                    }
                    SyntaxElement::Node(child) if child.kind() == K::Name => {
                        if let Some(name) = ast::Name::cast(child) {
                            emit_headless_path(out, &name);
                        }
                    }
                    SyntaxElement::Token(tok)
                        if matches!(
                            tok.kind(),
                            K::LineComment | K::DocComment | K::BlockComment
                        ) =>
                    {
                        push_tok(out, &tok, TY_COMMENT, 0);
                    }
                    _ => {}
                }
            }
            return;
        }
        K::DirectiveAttachment | K::DeclSuffix | K::MaxDepth => {
            let is_wire = ast::DirectiveAttachment::cast(node.clone())
                .and_then(|d| d.builtin())
                .is_some_and(|b| b == fret_syntax::BuiltinDirective::Wire);
            let mut at_span: Option<ByteSpan> = None;
            for el in node.children_with_tokens() {
                match el {
                    SyntaxElement::Token(tok) if tok.kind() == K::At => {
                        if let Some(prev) = at_span.replace(bytes(tok.range())) {
                            push(out, prev, TY_DECORATOR, 0);
                        }
                    }
                    SyntaxElement::Node(child) if child.kind() == K::SurfaceKey => {
                        let first_tok = child.children_with_tokens().find_map(|item| match item {
                            SyntaxElement::Token(tok) if tok.kind() == K::Ident => Some(tok),
                            _ => None,
                        });
                        let has_only_ident = child.children_with_tokens().all(|item| {
                            matches!(item, SyntaxElement::Token(tok) if tok.kind() == K::Ident)
                        });
                        if let (Some(at), Some(id)) = (at_span.take(), first_tok) {
                            let id_span = bytes(id.range());
                            if has_only_ident && at.end == id_span.start {
                                push(
                                    out,
                                    ByteSpan {
                                        start: at.start,
                                        end: id_span.end,
                                    },
                                    TY_DECORATOR,
                                    0,
                                );
                            } else {
                                push(out, at, TY_DECORATOR, 0);
                                emit_node_comments_and_idents(out, &child, TY_DECORATOR, 0);
                            }
                        } else {
                            emit_node_comments_and_idents(out, &child, TY_DECORATOR, 0);
                        }
                    }
                    SyntaxElement::Token(tok) if tok.kind() == K::Ident && at_span.is_some() => {
                        let at = at_span.take().unwrap();
                        let id_span = bytes(tok.range());
                        if at.end == id_span.start {
                            push(
                                out,
                                ByteSpan {
                                    start: at.start,
                                    end: id_span.end,
                                },
                                TY_DECORATOR,
                                0,
                            );
                        } else {
                            push(out, at, TY_DECORATOR, 0);
                            push(out, id_span, TY_DECORATOR, 0);
                        }
                    }
                    SyntaxElement::Node(child)
                        if is_wire && child.kind() == K::DirectivePayload =>
                    {
                        if let Some(at) = at_span.take() {
                            push(out, at, TY_DECORATOR, 0);
                        }
                        collect_wire_payload(&child, visible, out);
                    }
                    SyntaxElement::Node(child) => {
                        if let Some(at) = at_span.take() {
                            push(out, at, TY_DECORATOR, 0);
                        }
                        collect_node(&child, visible, out);
                    }
                    SyntaxElement::Token(tok) => {
                        if let Some(at) = at_span.take() {
                            push(out, at, TY_DECORATOR, 0);
                        }
                        classify_token(&tok, node, out);
                    }
                }
            }
            if let Some(at) = at_span {
                push(out, at, TY_DECORATOR, 0);
            }
            return;
        }
        K::StateScope => {
            for el in node.children_with_tokens() {
                match el {
                    SyntaxElement::Token(tok)
                        if tok.kind() == K::Ident && tok.text() == "state_scope" =>
                    {
                        push_tok(out, &tok, TY_KEYWORD, 0);
                    }
                    SyntaxElement::Node(child) if child.kind() == K::Name => {
                        emit_node_comments_and_idents(out, &child, TY_VARIABLE, MOD_DECLARATION);
                    }
                    SyntaxElement::Node(child) => collect_node(&child, visible, out),
                    SyntaxElement::Token(tok) => classify_token(&tok, node, out),
                }
            }
            return;
        }
        K::PostfixField => {
            if let Some(field) = ast::PostfixField::cast(node.clone()) {
                if field.state_handle().is_some() {
                    for el in node.children_with_tokens() {
                        match el {
                            SyntaxElement::Node(child) if child.kind() == K::Ref => {
                                emit_ref_tokens(out, &child, false);
                            }
                            SyntaxElement::Token(tok) if tok.kind() == K::Ident => {
                                let mods = if is_adr0029_sentinel(tok.text()) {
                                    MOD_DEFAULT_LIBRARY
                                } else {
                                    0
                                };
                                push_tok(out, &tok, TY_ENUM_MEMBER, mods);
                            }
                            SyntaxElement::Node(child) => collect_node(&child, visible, out),
                            SyntaxElement::Token(tok) => classify_token(&tok, node, out),
                        }
                    }
                    return;
                }
                if field.state_scope().is_some() {
                    for el in node.children_with_tokens() {
                        match el {
                            SyntaxElement::Node(child) if child.kind() == K::NameExpr => {
                                let mut seg_idx = 0usize;
                                for sub in child.children_with_tokens() {
                                    match sub {
                                        SyntaxElement::Node(name_node)
                                            if name_node.kind() == K::Name =>
                                        {
                                            for name_el in name_node.children_with_tokens() {
                                                match name_el {
                                                    SyntaxElement::Token(tok)
                                                        if tok.kind() == K::Ident =>
                                                    {
                                                        if seg_idx == 0 {
                                                            push_tok(
                                                                out,
                                                                &tok,
                                                                TY_NAMESPACE,
                                                                MOD_DEFAULT_LIBRARY,
                                                            );
                                                        } else {
                                                            push_tok(out, &tok, TY_VARIABLE, 0);
                                                        }
                                                        seg_idx += 1;
                                                    }
                                                    SyntaxElement::Token(tok) => {
                                                        classify_token(&tok, &name_node, out);
                                                    }
                                                    SyntaxElement::Node(nested) => {
                                                        collect_node(&nested, visible, out);
                                                    }
                                                }
                                            }
                                        }
                                        SyntaxElement::Node(other) => {
                                            collect_node(&other, visible, out);
                                        }
                                        SyntaxElement::Token(tok) => {
                                            classify_token(&tok, &child, out);
                                        }
                                    }
                                }
                            }
                            SyntaxElement::Token(tok) if tok.kind() == K::Ident => {
                                let mods = if is_adr0029_sentinel(tok.text()) {
                                    MOD_DEFAULT_LIBRARY
                                } else {
                                    0
                                };
                                push_tok(out, &tok, TY_ENUM_MEMBER, mods);
                            }
                            SyntaxElement::Node(child) => collect_node(&child, visible, out),
                            SyntaxElement::Token(tok) => classify_token(&tok, node, out),
                        }
                    }
                    return;
                }
            }
        }
        K::DotEnum => {
            let mut dot_span: Option<ByteSpan> = None;
            for el in node.children_with_tokens() {
                match el {
                    SyntaxElement::Token(tok) if tok.kind() == K::Dot => {
                        if let Some(prev) = dot_span.replace(bytes(tok.range())) {
                            push(out, prev, TY_ENUM_MEMBER, 0);
                        }
                    }
                    SyntaxElement::Token(tok) if tok.kind() == K::Ident => {
                        let mods = if is_adr0029_sentinel(tok.text()) {
                            MOD_DEFAULT_LIBRARY
                        } else {
                            0
                        };
                        let id_span = bytes(tok.range());
                        if let Some(dot) = dot_span.take() {
                            if dot.end == id_span.start {
                                push(
                                    out,
                                    ByteSpan {
                                        start: dot.start,
                                        end: id_span.end,
                                    },
                                    TY_ENUM_MEMBER,
                                    mods,
                                );
                            } else {
                                push(out, dot, TY_ENUM_MEMBER, mods);
                                push(out, id_span, TY_ENUM_MEMBER, mods);
                            }
                        } else {
                            push(out, id_span, TY_ENUM_MEMBER, mods);
                        }
                    }
                    SyntaxElement::Node(child) => {
                        if let Some(dot) = dot_span.take() {
                            push(out, dot, TY_ENUM_MEMBER, 0);
                        }
                        collect_node(&child, visible, out);
                    }
                    SyntaxElement::Token(tok) => {
                        if let Some(dot) = dot_span.take() {
                            push(out, dot, TY_ENUM_MEMBER, 0);
                        }
                        classify_token(&tok, node, out);
                    }
                }
            }
            if let Some(dot) = dot_span {
                push(out, dot, TY_ENUM_MEMBER, 0);
            }
            return;
        }
        K::RootSpread => {
            for el in node.children_with_tokens() {
                match el {
                    SyntaxElement::Token(tok) if tok.kind() == K::Ellipsis => {
                        push_tok(out, &tok, TY_OPERATOR, 0);
                    }
                    SyntaxElement::Token(tok) if tok.kind() == K::Ident && tok.text() == "root" => {
                        push_tok(out, &tok, TY_PARAMETER, 0);
                    }
                    SyntaxElement::Node(child) => collect_node(&child, visible, out),
                    SyntaxElement::Token(tok) => classify_token(&tok, node, out),
                }
            }
            return;
        }
        K::RootCapability => {
            for el in node.children_with_tokens() {
                match el {
                    SyntaxElement::Node(child) if child.kind() == K::Name => {
                        for name_el in child.children_with_tokens() {
                            match name_el {
                                SyntaxElement::Token(tok) if tok.kind() == K::Ident => {
                                    let mods = if is_capability_alias(tok.text()) {
                                        MOD_DEFAULT_LIBRARY
                                    } else {
                                        0
                                    };
                                    push_tok(out, &tok, TY_TYPE, mods);
                                }
                                SyntaxElement::Token(tok) => classify_token(&tok, &child, out),
                                SyntaxElement::Node(sub) => collect_node(&sub, visible, out),
                            }
                        }
                    }
                    SyntaxElement::Token(tok) if tok.kind() == K::Minus => {
                        push_tok(out, &tok, TY_OPERATOR, 0);
                    }
                    SyntaxElement::Node(child) if child.kind() == K::SurfaceKey => {
                        emit_node_comments_and_idents(out, &child, TY_PROPERTY, 0);
                    }
                    SyntaxElement::Token(tok) => classify_token(&tok, node, out),
                    SyntaxElement::Node(child) => collect_node(&child, visible, out),
                }
            }
            return;
        }
        K::ThemePatchEntry => {
            for el in node.children_with_tokens() {
                match el {
                    SyntaxElement::Token(tok) if tok.kind() == K::Dollar => {
                        push_tok(out, &tok, TY_PROPERTY, 0);
                    }
                    SyntaxElement::Node(child) if child.kind() == K::TokenPath => {
                        emit_property_tokens(out, &child);
                    }
                    SyntaxElement::Node(child) => collect_node(&child, visible, out),
                    SyntaxElement::Token(tok) => classify_token(&tok, node, out),
                }
            }
            return;
        }
        K::Param => {
            if let Some(param) = ast::Param::cast(node.clone()) {
                let is_inout = matches!(
                    param.mode(),
                    ast::ParamMode::Inout | ast::ParamMode::RequiredInout
                );
                let mut inout_span: Option<ByteSpan> = None;
                for el in node.children_with_tokens() {
                    match el {
                        SyntaxElement::Token(tok)
                            if tok.kind() == K::Ident && tok.text() == "inout" =>
                        {
                            if let Some(prev) = inout_span.replace(bytes(tok.range())) {
                                push(out, prev, TY_KEYWORD, 0);
                            }
                        }
                        SyntaxElement::Token(tok)
                            if matches!(tok.kind(), K::Question | K::Bang)
                                && inout_span.is_some() =>
                        {
                            let inout = inout_span.take().unwrap();
                            let op = bytes(tok.range());
                            if inout.end == op.start {
                                push(
                                    out,
                                    ByteSpan {
                                        start: inout.start,
                                        end: op.end,
                                    },
                                    TY_KEYWORD,
                                    0,
                                );
                            } else {
                                push(out, inout, TY_KEYWORD, 0);
                                push(out, op, TY_KEYWORD, 0);
                            }
                        }
                        SyntaxElement::Token(tok) => {
                            if let Some(inout) = inout_span.take() {
                                push(out, inout, TY_KEYWORD, 0);
                            }
                            if tok.kind() == K::Ident && tok.text() == "Props" {
                                push_tok(out, &tok, TY_TYPE, MOD_DEFAULT_LIBRARY);
                            } else if tok.kind() == K::Ident && tok.text() == "root" {
                                push_tok(out, &tok, TY_PARAMETER, MOD_DECLARATION);
                            } else {
                                classify_token(&tok, node, out);
                            }
                        }
                        SyntaxElement::Node(child) => {
                            if let Some(inout) = inout_span.take() {
                                push(out, inout, TY_KEYWORD, 0);
                            }
                            if child.kind() == K::Name {
                                let mods = if is_inout {
                                    MOD_DECLARATION | MOD_MODIFICATION
                                } else {
                                    MOD_DECLARATION
                                };
                                emit_node_comments_and_idents(out, &child, TY_PARAMETER, mods);
                            } else if child.kind() == K::CallExpr
                                && param.state_initializer().is_some()
                            {
                                for call_el in child.children_with_tokens() {
                                    match call_el {
                                        SyntaxElement::Node(sub) if sub.kind() == K::Name => {
                                            emit_node_comments_and_idents(out, &sub, TY_KEYWORD, 0);
                                        }
                                        SyntaxElement::Node(sub) => {
                                            collect_node(&sub, visible, out);
                                        }
                                        SyntaxElement::Token(tok) => {
                                            classify_token(&tok, &child, out);
                                        }
                                    }
                                }
                            } else {
                                collect_node(&child, visible, out);
                            }
                        }
                    }
                }
                if let Some(inout) = inout_span {
                    push(out, inout, TY_KEYWORD, 0);
                }
                return;
            }
        }
        K::Ref => {
            let decl = node
                .parent()
                .is_some_and(|p| matches!(p.kind(), K::Node | K::SlotHeadArg));
            emit_ref_tokens(out, node, decl);
            return;
        }
        K::Query => {
            emit_property_tokens(out, node);
            return;
        }
        _ => {}
    }

    for element in node.children_with_tokens() {
        match element {
            SyntaxElement::Node(child) => collect_node(&child, visible, out),
            SyntaxElement::Token(token) => classify_token(&token, node, out),
        }
    }
}

fn classify_token(token: &SyntaxToken, parent: &SyntaxNode, out: &mut Vec<RawToken>) {
    match token.kind() {
        K::LineComment | K::DocComment | K::BlockComment => push_tok(out, token, TY_COMMENT, 0),
        K::String | K::Raw | K::FmtOpen | K::FmtText | K::FmtEscape | K::FmtClose => {
            push_tok(out, token, TY_STRING, 0)
        }
        K::NumCandidate | K::Color => push_tok(out, token, TY_NUMBER, 0),
        K::BindForward
        | K::Bind
        | K::Arrow
        | K::ThinArrow
        | K::Ellipsis
        | K::DotDot
        | K::Coalesce
        | K::Or
        | K::And
        | K::EqEq
        | K::NotEq
        | K::Le
        | K::Ge
        | K::Plus
        | K::Minus
        | K::Star
        | K::Slash
        | K::Percent
        | K::Bang => push_tok(out, token, TY_OPERATOR, 0),
        K::Ident => classify_ident(token, parent, out),
        _ => {}
    }
}

fn classify_ident(token: &SyntaxToken, parent: &SyntaxNode, out: &mut Vec<RawToken>) {
    let text = token.text();
    match parent.kind() {
        K::Component if text == "component" => push_tok(out, token, TY_KEYWORD, 0),
        K::Skin if text == "skin" => push_tok(out, token, TY_KEYWORD, 0),
        K::Enum if text == "enum" => push_tok(out, token, TY_KEYWORD, 0),
        K::Struct if text == "struct" => push_tok(out, token, TY_KEYWORD, 0),
        K::TypeAlias if text == "type" => push_tok(out, token, TY_KEYWORD, 0),
        K::Tokens if matches!(text, "tokens" | "as") => push_tok(out, token, TY_KEYWORD, 0),
        K::Theme if matches!(text, "theme" | "for" | "extends") => {
            push_tok(out, token, TY_KEYWORD, 0)
        }
        K::SkinMatch | K::MatchNode | K::MatchHandler | K::MatchExpr if text == "match" => {
            push_tok(out, token, TY_KEYWORD, 0)
        }
        K::WhenBlock if text == "when" => push_tok(out, token, TY_KEYWORD, 0),
        K::WhenElse if matches!(text, "else" | "when") => push_tok(out, token, TY_KEYWORD, 0),
        K::ExportSlot | K::ExportSlotGroup if matches!(text, "export" | "slot") => {
            push_tok(out, token, TY_KEYWORD, 0)
        }
        K::ExportOn | K::ExportOnGroup if matches!(text, "export" | "on") => {
            push_tok(out, token, TY_KEYWORD, 0)
        }
        K::ExportPart | K::ExportPartGroup | K::PartSpec
            if matches!(text, "as" | "export" | "part") =>
        {
            push_tok(out, token, TY_KEYWORD, 0)
        }
        K::PartSpec | K::ExportPart if text == "Skin" => {
            push_tok(out, token, TY_TYPE, MOD_DEFAULT_LIBRARY)
        }
        K::PackageVisibility if matches!(text, "export" | "package") => {
            push_tok(out, token, TY_KEYWORD, 0)
        }
        K::TypeParams => push_tok(out, token, TY_TYPE_PARAM, MOD_DECLARATION),
        K::EventKey => push_tok(out, token, TY_EVENT, 0),
        K::SurfaceKey => {
            let grand = parent.parent().map(SyntaxNode::kind);
            match grand {
                Some(K::ExportOn) => push_tok(out, token, TY_EVENT, MOD_DECLARATION),
                Some(K::ExportSlot | K::ExportPart | K::PartSpec | K::Field) => {
                    push_tok(out, token, TY_PROPERTY, MOD_DECLARATION)
                }
                Some(
                    K::Actual
                    | K::Property
                    | K::RecordField
                    | K::OverridePart
                    | K::ModPart
                    | K::PartSkin
                    | K::Arg,
                ) => push_tok(out, token, TY_PROPERTY, 0),
                _ => push_tok(out, token, TY_PROPERTY, 0),
            }
        }
        K::LocalBind => push_tok(out, token, TY_VARIABLE, MOD_DECLARATION),
        K::Name => {
            let grand = parent.parent().map(SyntaxNode::kind);
            match grand {
                Some(K::Component) => push_tok(out, token, TY_CLASS, MOD_DECLARATION),
                Some(K::Enum) => push_tok(out, token, TY_ENUM, MOD_DECLARATION),
                Some(K::EnumCase) => push_tok(out, token, TY_ENUM_MEMBER, MOD_DECLARATION),
                Some(K::Struct) => push_tok(out, token, TY_STRUCT, MOD_DECLARATION),
                Some(K::TypeAlias | K::Skin | K::Tokens | K::Theme | K::Keyframes) => {
                    push_tok(out, token, TY_TYPE, MOD_DECLARATION)
                }
                Some(K::FnDecl | K::Action) => push_tok(out, token, TY_FUNCTION, MOD_DECLARATION),
                Some(K::Event) => push_tok(out, token, TY_EVENT, MOD_DECLARATION),
                Some(K::State | K::Computed | K::Extern | K::ContextDecl | K::Out) => {
                    push_tok(out, token, TY_VARIABLE, MOD_DECLARATION)
                }
                Some(K::ConstDecl) => {
                    push_tok(out, token, TY_VARIABLE, MOD_DECLARATION | MOD_READONLY)
                }
                Some(K::SkinParam) => push_tok(out, token, TY_PARAMETER, MOD_DECLARATION),
                Some(K::CallExpr | K::EmitOp) => push_tok(out, token, TY_FUNCTION, 0),
                Some(K::TypeArgs) if is_capability_alias(text) => {
                    push_tok(out, token, TY_TYPE, MOD_DEFAULT_LIBRARY)
                }
                Some(K::TypeExpr) => {
                    let mods = if is_capability_alias(text) {
                        MOD_DEFAULT_LIBRARY
                    } else {
                        0
                    };
                    push_tok(out, token, TY_TYPE, mods);
                }
                Some(K::Node) => {
                    if text.starts_with(|c: char| c.is_ascii_uppercase()) {
                        push_tok(out, token, TY_CLASS, 0);
                    } else {
                        push_tok(out, token, TY_KEYWORD, 0);
                    }
                }
                _ => {
                    if text.starts_with(|c: char| c.is_ascii_uppercase()) {
                        push_tok(out, token, TY_TYPE, 0);
                    } else {
                        push_tok(out, token, TY_VARIABLE, 0);
                    }
                }
            }
        }
        K::LiteralExpr if matches!(text, "true" | "false" | "null") => {
            push_tok(out, token, TY_KEYWORD, 0)
        }
        _ if matches!(
            text,
            "import"
                | "from"
                | "as"
                | "export"
                | "package"
                | "const"
                | "context"
                | "fn"
                | "extern"
                | "readonly"
                | "secret"
                | "action"
                | "bus"
                | "state"
                | "computed"
                | "out"
                | "event"
                | "let"
                | "if"
                | "else"
                | "match"
                | "for"
                | "in"
                | "key"
                | "when"
                | "slot"
                | "fill"
                | "on"
                | "set"
                | "emit"
                | "provide"
                | "consume"
                | "override"
                | "part"
                | "command_context"
                | "mask"
                | "using"
                | "choreography"
                | "keyframes"
                | "keymap"
                | "play"
                | "cue"
                | "at"
                | "to"
                | "handoff"
                | "state_scope"
                | "true"
                | "false"
                | "null"
        ) =>
        {
            push_tok(out, token, TY_KEYWORD, 0)
        }
        _ => {}
    }
}
