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
    let segs: Vec<_> = name.segments().collect();
    if segs.first().is_some_and(|tok| tok.text() == "headless") {
        push_tok(out, &segs[0], TY_NAMESPACE, MOD_DEFAULT_LIBRARY);
        if let Some(ctrl) = segs.get(1) {
            push_tok(out, ctrl, TY_TYPE, MOD_DEFAULT_LIBRARY);
        }
        if let Some(role) = segs.get(2) {
            push_tok(out, role, TY_ENUM_MEMBER, MOD_DEFAULT_LIBRARY);
        }
        for extra in segs.iter().skip(3) {
            push_tok(out, extra, TY_TYPE, 0);
        }
    } else {
        for (idx, seg) in segs.iter().enumerate() {
            let ty = if idx + 1 < segs.len() {
                TY_NAMESPACE
            } else {
                TY_TYPE
            };
            push_tok(out, seg, ty, 0);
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
            let mut at_start = None;
            for el in node.children_with_tokens() {
                match el {
                    SyntaxElement::Token(tok) if tok.kind() == K::At => {
                        at_start = Some(tok.range().start as usize);
                    }
                    SyntaxElement::Node(child) if child.kind() == K::SurfaceKey => {
                        let end = child.range().end as usize;
                        let start = at_start.take().unwrap_or(child.range().start as usize);
                        push(out, ByteSpan { start, end }, TY_DECORATOR, 0);
                    }
                    SyntaxElement::Token(tok) if tok.kind() == K::Ident && at_start.is_some() => {
                        let start = at_start.take().unwrap_or(tok.range().start as usize);
                        push(
                            out,
                            ByteSpan {
                                start,
                                end: tok.range().end as usize,
                            },
                            TY_DECORATOR,
                            0,
                        );
                    }
                    SyntaxElement::Node(child)
                        if is_wire && child.kind() == K::DirectivePayload =>
                    {
                        // Highlight `@wire(headless::Controller::Role)` with 3-segment roles.
                        for sub in child.descendants() {
                            if sub.kind() == K::Name
                                && let Some(name) = ast::Name::cast(sub.clone())
                                && split_headless_path(&crate::syntax::path(&name)).is_some()
                            {
                                emit_headless_path(out, &name);
                                return;
                            }
                        }
                        collect_node(&child, visible, out);
                    }
                    SyntaxElement::Node(child) => collect_node(&child, visible, out),
                    SyntaxElement::Token(tok) => classify_token(&tok, node, out),
                }
            }
            if let Some(start) = at_start {
                push(
                    out,
                    ByteSpan {
                        start,
                        end: start + 1,
                    },
                    TY_DECORATOR,
                    0,
                );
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
                        if let Some(name) = ast::Name::cast(child) {
                            for seg in name.segments() {
                                push_tok(out, &seg, TY_VARIABLE, MOD_DECLARATION);
                            }
                        }
                    }
                    SyntaxElement::Node(child) => collect_node(&child, visible, out),
                    SyntaxElement::Token(tok) => classify_token(&tok, node, out),
                }
            }
            return;
        }
        K::PostfixField => {
            if let Some(field) = ast::PostfixField::cast(node.clone()) {
                if let Some(handle) = field.state_handle() {
                    if let Some(tok) = handle.name() {
                        let start = ast::token(handle.syntax(), K::Amp)
                            .map_or(tok.range().start as usize, |a| a.range().start as usize);
                        push(
                            out,
                            ByteSpan {
                                start,
                                end: tok.range().end as usize,
                            },
                            TY_VARIABLE,
                            0,
                        );
                    }
                    if let Some(member) = field.member() {
                        let mods = if is_adr0029_sentinel(member.text()) {
                            MOD_DEFAULT_LIBRARY
                        } else {
                            0
                        };
                        push_tok(out, &member, TY_ENUM_MEMBER, mods);
                    }
                    return;
                }
                if let Some(scope_name) = field.state_scope() {
                    if let Some(ast::Expr::Name(recv)) = field.receiver()
                        && let Some(path) = recv.name()
                        && let Some(scope_kw) = path.segments().next()
                    {
                        push_tok(out, &scope_kw, TY_NAMESPACE, MOD_DEFAULT_LIBRARY);
                    }
                    push_tok(out, &scope_name, TY_VARIABLE, 0);
                    if let Some(member) = field.member() {
                        let mods = if is_adr0029_sentinel(member.text()) {
                            MOD_DEFAULT_LIBRARY
                        } else {
                            0
                        };
                        push_tok(out, &member, TY_ENUM_MEMBER, mods);
                    }
                    return;
                }
            }
        }
        K::DotEnum => {
            if let Some(dot_enum) = ast::DotEnum::cast(node.clone()) {
                if let Some(member) = dot_enum.member() {
                    let start = ast::token(node, K::Dot)
                        .map_or(member.range().start as usize, |d| d.range().start as usize);
                    let mods = if is_adr0029_sentinel(member.text()) {
                        MOD_DEFAULT_LIBRARY
                    } else {
                        0
                    };
                    push(
                        out,
                        ByteSpan {
                            start,
                            end: member.range().end as usize,
                        },
                        TY_ENUM_MEMBER,
                        mods,
                    );
                }
                for arg in dot_enum.arguments() {
                    collect_node(arg.syntax(), visible, out);
                }
                return;
            }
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
                        if let Some(name) = ast::Name::cast(child) {
                            for seg in name.segments() {
                                let mods = if is_capability_alias(seg.text()) {
                                    MOD_DEFAULT_LIBRARY
                                } else {
                                    0
                                };
                                push_tok(out, &seg, TY_TYPE, mods);
                            }
                        }
                    }
                    SyntaxElement::Token(tok) if tok.kind() == K::Minus => {
                        push_tok(out, &tok, TY_OPERATOR, 0);
                    }
                    SyntaxElement::Node(child) if child.kind() == K::SurfaceKey => {
                        if let Some(id) = ast::SurfaceKey::cast(child).and_then(|k| k.identifier())
                        {
                            push_tok(out, &id, TY_PROPERTY, 0);
                        }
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
                        push(out, bytes(child.range()), TY_PROPERTY, 0);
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
                let mut inout_start = None;
                for el in node.children_with_tokens() {
                    match el {
                        SyntaxElement::Token(tok)
                            if tok.kind() == K::Ident && tok.text() == "inout" =>
                        {
                            inout_start = Some(tok.range());
                        }
                        SyntaxElement::Token(tok)
                            if matches!(tok.kind(), K::Question | K::Bang)
                                && inout_start.is_some() =>
                        {
                            let start = inout_start.take().unwrap().start as usize;
                            push(
                                out,
                                ByteSpan {
                                    start,
                                    end: tok.range().end as usize,
                                },
                                TY_KEYWORD,
                                0,
                            );
                        }
                        SyntaxElement::Token(tok) => {
                            if let Some(range) = inout_start.take() {
                                push(out, bytes(range), TY_KEYWORD, 0);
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
                            if let Some(range) = inout_start.take() {
                                push(out, bytes(range), TY_KEYWORD, 0);
                            }
                            if child.kind() == K::Name {
                                let mods = if is_inout {
                                    MOD_DECLARATION | MOD_MODIFICATION
                                } else {
                                    MOD_DECLARATION
                                };
                                if let Some(name) = ast::Name::cast(child) {
                                    for seg in name.segments() {
                                        push_tok(out, &seg, TY_PARAMETER, mods);
                                    }
                                }
                            } else if child.kind() == K::CallExpr
                                && param.state_initializer().is_some()
                                && let Some(call) = ast::CallExpr::cast(child.clone())
                                && let Some(callee) = call.name()
                            {
                                push(out, bytes(callee.syntax().range()), TY_KEYWORD, 0);
                                for arg in call.arguments() {
                                    collect_node(arg.syntax(), visible, out);
                                }
                            } else {
                                collect_node(&child, visible, out);
                            }
                        }
                    }
                }
                if let Some(range) = inout_start {
                    push(out, bytes(range), TY_KEYWORD, 0);
                }
                return;
            }
        }
        K::Ref => {
            if let Some(r) = ast::Ref::cast(node.clone())
                && let Some(name) = r.name()
            {
                let start = ast::token(node, K::Amp)
                    .map_or(name.range().start as usize, |a| a.range().start as usize);
                let decl = node
                    .parent()
                    .is_some_and(|p| matches!(p.kind(), K::Node | K::SlotHeadArg));
                push(
                    out,
                    ByteSpan {
                        start,
                        end: name.range().end as usize,
                    },
                    TY_VARIABLE,
                    if decl { MOD_DECLARATION } else { 0 },
                );
                return;
            }
        }
        K::Query => {
            push(out, bytes(node.range()), TY_PROPERTY, 0);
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
