use std::sync::Arc;

use fret_data::{
    BlueprintError, SandboxPolicy, UiBlueprint, ValidationIssue,
    asset::{
        AssetBytes, AssetUri, CompositeAssetProvider, LoadOutcome, MemoryAssetProvider,
        load_blueprint_with_policy,
    },
};
use fret_syntax::{ParseLimits, SyntaxElement, SyntaxKind as Kind, SyntaxNode};
use fret_ui_assets::BuiltinAssetProvider;
use serde::Serialize;

const ENTRY: &str = "demo.fret";

pub(crate) const PARSE_LIMITS: ParseLimits = ParseLimits {
    max_bytes: 256 * 1024,
    max_depth: 64,
    max_errors: 32,
};

#[derive(Serialize)]
pub(crate) struct Diagnostic {
    start: usize,
    end: usize,
    file: Option<String>,
    code: String,
    message: String,
}

impl From<BlueprintError> for Diagnostic {
    fn from(error: BlueprintError) -> Self {
        let file = error.diagnostics.first().and_then(|d| d.uri.as_deref());
        Self {
            start: error.span.start,
            end: error.span.start + error.span.len,
            file: file.filter(|uri| *uri != ENTRY).map(str::to_owned),
            code: "Blueprint".into(),
            message: error.message,
        }
    }
}

impl From<ValidationIssue> for Diagnostic {
    fn from(issue: ValidationIssue) -> Self {
        Self {
            start: issue.span.start,
            end: issue.span.start + issue.span.len,
            file: None,
            code: format!("{:?}", issue.kind),
            message: issue.message,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Highlight {
    start: u32,
    end: u32,
    class: &'static str,
}

pub(crate) fn highlight_source(code: &str, highlights: &mut Vec<Highlight>) {
    let parsed = fret_syntax::parse_with_limits(code, PARSE_LIMITS);
    syntax_colors(&parsed.root(), highlights);
}

pub(crate) fn read(
    code: &str,
    policy: &SandboxPolicy,
    highlights: &mut Vec<Highlight>,
    highlight: bool,
) -> Result<UiBlueprint, Vec<Diagnostic>> {
    let parsed = fret_syntax::parse_with_limits(code, PARSE_LIMITS);
    if highlight {
        syntax_colors(&parsed.root(), highlights);
    }
    if !parsed.is_ok() {
        return Err(parsed
            .diagnostics()
            .iter()
            .map(|d| Diagnostic {
                start: d.range.start as usize,
                end: d.range.end as usize,
                file: None,
                code: format!("{:?}", d.code),
                message: d.message.clone(),
            })
            .collect());
    }
    let blueprint = || -> Result<_, BlueprintError> {
        let invalid_asset = |error: &dyn std::error::Error| {
            BlueprintError::new(Default::default(), error.to_string())
        };
        let mut memory = MemoryAssetProvider::default();
        memory
            .insert(ENTRY, AssetBytes::Shared(Arc::from(code.as_bytes())))
            .map_err(|error| invalid_asset(&error))?;
        let mut provider = CompositeAssetProvider::new(memory, BuiltinAssetProvider::new())
            .map_err(|error| invalid_asset(&error))?;
        let uri = AssetUri::new(ENTRY).map_err(|error| invalid_asset(&error))?;
        match load_blueprint_with_policy(&mut provider, &uri, policy)? {
            LoadOutcome::Ready(blueprint) => Ok(blueprint),
            _ => Err(BlueprintError::new(
                Default::default(),
                "Asset load pending",
            )),
        }
    };
    blueprint().map_err(|error| vec![error.into()])
}

pub(crate) fn grant_assets(policy: &mut SandboxPolicy) {
    policy.allow_asset(ENTRY);
    for package in [
        "@fret_ui/app",
        "@fret_ui/studio",
        "@fret_ui/icons",
        "@fret_ui/game",
        "@fret_ui/hud_recipes",
        "@fret_ui/stories",
    ] {
        policy
            .allow_asset(format!("{package}/fret.toml"))
            .allow_asset_prefix(format!("{package}/src"));
    }
    for path in [
        "@fret_ui/app/cues",
        "@fret_ui/app/fonts",
        "@fret_ui/app/locales",
        "@fret_ui/studio/locales",
        "@fret_ui/icons/assets",
        "@fret_ui/stories/assets",
    ] {
        policy.allow_asset_prefix(path);
    }
}

fn syntax_colors(node: &SyntaxNode, output: &mut Vec<Highlight>) {
    for element in node.children_with_tokens() {
        match element {
            SyntaxElement::Node(child) => syntax_colors(&child, output),
            SyntaxElement::Token(token) => {
                let range = token.range();
                let text = token.text();
                let kind = token.kind();
                let owner = node.kind();
                let parent = node.parent().map(SyntaxNode::kind);
                let rest = || node.text()[(range.end - node.range().start) as usize..].trim_start();
                let class = match kind {
                    Kind::DocComment => "doc-comment",
                    Kind::LineComment | Kind::BlockComment => "comment",
                    _ if kind.is_trivia() || range.start == range.end => continue,
                    _ if owner == Kind::FretHeader => "attribute",
                    Kind::String | Kind::Raw if owner == Kind::TokenKey => "property",
                    Kind::String | Kind::Raw if owner == Kind::TokenPath => "token-query",
                    Kind::String => {
                        quoted_colors(text, range.start, output);
                        continue;
                    }
                    Kind::Raw | Kind::FmtOpen | Kind::FmtClose | Kind::FmtText => "string",
                    Kind::FmtEscape => "escape",
                    Kind::Color => "color",
                    Kind::NumCandidate | Kind::FmtPrecision => "number",
                    Kind::Ident => match owner {
                        Kind::Name if rest().starts_with("::") && !rest().starts_with("::<") => {
                            "namespace"
                        }
                        Kind::Name => match parent {
                            Some(Kind::Node | Kind::WrapsClause | Kind::Component) => {
                                tag_class(text)
                            }
                            Some(
                                Kind::FnDecl
                                | Kind::Action
                                | Kind::Event
                                | Kind::EmitOp
                                | Kind::MotionCue,
                            ) => "function",
                            Some(Kind::CallExpr | Kind::NameExpr)
                                if node.text().contains("::") && pascal(text) =>
                            {
                                "constant"
                            }
                            Some(Kind::CallExpr) => "function",
                            Some(Kind::EnumCase | Kind::ConstDecl) => "constant",
                            Some(Kind::Param) => "variable-param",
                            Some(Kind::Import | Kind::ImportItem) => "namespace",
                            Some(Kind::Tokens) if !pascal(text) => "namespace",
                            Some(Kind::TypeExpr | Kind::TypeArgs | Kind::TypeParams) => {
                                type_class(text)
                            }
                            Some(
                                Kind::TypeAlias
                                | Kind::Struct
                                | Kind::Enum
                                | Kind::Skin
                                | Kind::SkinSpread
                                | Kind::Theme
                                | Kind::Tokens,
                            ) => "type",
                            _ if pascal(text) => "type",
                            _ => continue,
                        },
                        Kind::Ref => "handle",
                        Kind::TokenPath if rest().starts_with(['.', '[', ':']) => "namespace",
                        Kind::TokenPath => "token-query",
                        Kind::SurfaceKey => match parent {
                            Some(
                                Kind::Directive | Kind::DirectiveAttachment | Kind::DeclSuffix,
                            ) => "attribute",
                            Some(Kind::TokenPath) => "token-query",
                            Some(Kind::Policy) => "constant",
                            _ => "property",
                        },
                        Kind::TokenKey
                        | Kind::TrackField
                        | Kind::PostfixField
                        | Kind::PlaceField => "property",
                        Kind::LocalBind
                            if matches!(
                                parent,
                                Some(Kind::FnParam | Kind::BindField | Kind::FillArg)
                            ) =>
                        {
                            "variable-param"
                        }
                        Kind::EventKey => "function",
                        Kind::ModOverride if text == "mod" => "attribute",
                        Kind::TypeParams => "type",
                        Kind::Param | Kind::PartSpec | Kind::ExportPart
                            if matches!(text, "Props" | "Skin") =>
                        {
                            "type-builtin"
                        }
                        Kind::VariantName if rest().starts_with("::") => "namespace",
                        Kind::VariantName | Kind::DotEnum | Kind::DotCase | Kind::Policy => {
                            "constant"
                        }
                        Kind::SkinParam if !matches!(text, "true" | "false" | "null") => {
                            "variable-param"
                        }
                        _ if matches!(text, "true" | "false" | "null") => "constant-builtin",
                        _ if KEYWORDS.contains(&text) => "keyword",
                        _ => continue,
                    },
                    Kind::At => "attribute",
                    Kind::Amp if owner == Kind::Ref => "handle",
                    Kind::Dollar => "token-query",
                    Kind::Dot | Kind::ColonColon | Kind::LBracket | Kind::RBracket
                        if owner == Kind::TokenPath =>
                    {
                        "token-query"
                    }
                    Kind::Dot if matches!(owner, Kind::DotEnum | Kind::DotCase | Kind::Policy) => {
                        "constant"
                    }
                    Kind::Lt | Kind::Gt if matches!(owner, Kind::TypeArgs | Kind::TypeParams) => {
                        "punctuation"
                    }
                    Kind::LParen
                    | Kind::RParen
                    | Kind::LBracket
                    | Kind::RBracket
                    | Kind::LBrace
                    | Kind::RBrace
                    | Kind::Comma
                    | Kind::Semicolon
                    | Kind::Colon
                    | Kind::Dot
                    | Kind::ColonColon
                    | Kind::InterpOpen
                    | Kind::InterpClose
                    | Kind::FmtColon => "punctuation",
                    Kind::Bind
                    | Kind::BindForward
                    | Kind::Arrow
                    | Kind::ThinArrow
                    | Kind::ColonEq
                    | Kind::Eq
                    | Kind::Question
                    | Kind::QuestionDot
                    | Kind::Coalesce
                    | Kind::Or
                    | Kind::Pipe
                    | Kind::And
                    | Kind::Bang
                    | Kind::EqEq
                    | Kind::NotEq
                    | Kind::Lt
                    | Kind::Le
                    | Kind::Gt
                    | Kind::Ge
                    | Kind::Plus
                    | Kind::Minus
                    | Kind::Star
                    | Kind::Slash
                    | Kind::Percent
                    | Kind::Ellipsis => "operator",
                    _ => continue,
                };
                push_color(output, range.start, range.end, class);
            }
        }
    }
}

fn pascal(word: &str) -> bool {
    word.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
}

// Keep these closed vocabulary lists in sync with the editor highlight query.
const BUILTIN_TAGS: &[&str] = &[
    "box",
    "row",
    "col",
    "flow",
    "grid",
    "grid_lanes",
    "stack",
    "frame",
    "spacer",
    "text",
    "rich_text",
    "rich",
    "text_input",
    "text_area",
    "button",
    "sprite",
    "nine_slice",
    "icon",
    "image",
    "scroll_view",
    "scroll",
    "viewport",
    "host_slot",
    "render_slot",
    "canvas",
    "custom",
    "TextInput",
    "TextArea",
];
const BUILTIN_TYPES: &[&str] = &[
    "Secret",
    "Props",
    "Skin",
    "Bool",
    "Int",
    "u64",
    "Number",
    "Ratio",
    "RatioScale",
    "Length",
    "NonPercentLength",
    "Angle",
    "Duration",
    "Color",
    "Gradient",
    "String",
    "RichSpan",
    "RichText",
    "Size",
    "TrackSize",
    "List",
    "RowKey",
];
const KEYWORDS: &[&str] = &[
    "import",
    "export",
    "package",
    "from",
    "as",
    "enum",
    "struct",
    "type",
    "const",
    "context",
    "fn",
    "extern",
    "readonly",
    "secret",
    "action",
    "state",
    "computed",
    "let",
    "tokens",
    "theme",
    "extends",
    "skin",
    "component",
    "wraps",
    "inout",
    "event",
    "out",
    "slot",
    "fill",
    "part",
    "override",
    "provide",
    "consume",
    "if",
    "else",
    "match",
    "for",
    "in",
    "key",
    "set",
    "emit",
    "write_intent",
    "on",
    "when",
    "using",
    "keyframes",
    "to",
    "choreography",
    "handoff",
    "cue",
    "at",
    "play",
    "transition",
    "keymap",
    "command_context",
    "mask",
];

fn tag_class(text: &str) -> &'static str {
    if BUILTIN_TAGS.contains(&text) {
        "tag-builtin"
    } else {
        "tag"
    }
}

fn type_class(text: &str) -> &'static str {
    if BUILTIN_TYPES.contains(&text) {
        "type-builtin"
    } else {
        "type"
    }
}

fn push_color(output: &mut Vec<Highlight>, start: u32, end: u32, class: &'static str) {
    if start == end {
        return;
    }
    if let Some(previous) = output
        .last_mut()
        .filter(|span| span.end == start && span.class == class)
    {
        previous.end = end;
    } else {
        output.push(Highlight { start, end, class });
    }
}

fn quoted_colors(text: &str, offset: u32, output: &mut Vec<Highlight>) {
    let mut chars = text.char_indices();
    let mut start = 0;
    while let Some((index, c)) = chars.next() {
        if c != '\\' {
            continue;
        }
        let Some((_, escaped)) = chars.next() else {
            break;
        };
        if escaped == 'u' {
            for (_, c) in chars.by_ref() {
                if c == '}' {
                    break;
                }
            }
        }
        let end = text.len() - chars.as_str().len();
        push_color(
            output,
            offset + start as u32,
            offset + index as u32,
            "string",
        );
        push_color(output, offset + index as u32, offset + end as u32, "escape");
        start = end;
    }
    push_color(
        output,
        offset + start as u32,
        offset + text.len() as u32,
        "string",
    );
}
