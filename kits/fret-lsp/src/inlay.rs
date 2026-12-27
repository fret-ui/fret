use fret_syntax::{
    BuiltinDirective, SyntaxKind as K, SyntaxNode, TextRange,
    ast::{self, AstNode, BindingMode, Expr},
};
use fret_tooling::{
    ByteSpan, Source,
    semantic::{DocumentIndex, ReferenceKind, SymbolKind},
};
use tower_lsp_server::ls_types::{InlayHint, InlayHintTooltip};

use crate::{
    index::Index,
    positions::range,
    syntax::{bytes, path, spelling},
};

const MAX_COUNTER_BYTES: usize = 64;
const MAX_THEME_BRANCHES: usize = 16;
const MAX_EVAL_STEPS: u8 = 32;

#[derive(Clone)]
enum ThemeEntry<'a> {
    Theme {
        doc: &'a DocumentIndex,
        schema_uri: String,
        schema_name: String,
        theme: ast::Theme,
    },
    Patch {
        doc: &'a DocumentIndex,
        patch: ast::ThemePatch,
    },
    ResetSchema {
        schema_uri: String,
        schema_name: String,
    },
    Unknown,
}

#[derive(Clone, Copy)]
struct EvalContext<'a> {
    workspace: Option<&'a Index>,
    doc: &'a DocumentIndex,
    themes: &'a [Vec<ThemeEntry<'a>>],
}

#[derive(Debug)]
struct Property {
    name: String,
    value: Expr,
}

impl Property {
    fn number(&self) -> Option<f64> {
        literal_number(&self.value)
    }

    fn string(&self) -> Option<String> {
        string_literal(&self.value)
    }

    fn is_variant(&self, name: &str) -> bool {
        matches!(&self.value, Expr::DotEnum(value) if value.member().is_some_and(|token| token.text() == name))
    }

    fn is_null(&self) -> bool {
        matches!(&self.value, Expr::Literal(value) if value.value().is_some_and(|token| token.text() == "null"))
    }

    fn visible_color(&self, ctx: EvalContext<'_>) -> Option<bool> {
        if ctx.themes.is_empty() {
            let mut remaining = MAX_EVAL_STEPS;
            return expr_color_visible(ctx.workspace, ctx.doc, &self.value, &[], &mut remaining);
        }
        let mut combined: Option<bool> = None;
        for branch in ctx.themes {
            let mut remaining = MAX_EVAL_STEPS;
            let visible =
                expr_color_visible(ctx.workspace, ctx.doc, &self.value, branch, &mut remaining)?;
            match combined {
                None => combined = Some(visible),
                Some(prev) if prev == visible => {}
                Some(_) => return None,
            }
        }
        combined
    }
}

fn literal_color_visible(value: &ast::LiteralExpr) -> Option<bool> {
    let token = value.value().filter(|token| token.kind() == K::Color)?;
    Some(match token.text().len() {
        5 => !token.text().ends_with('0'),
        9 => !token.text().ends_with("00"),
        _ => true,
    })
}

fn token_key_name(key: &ast::TokenKey) -> Option<String> {
    let token = key.spelling()?;
    if token.kind() == K::Ident {
        Some(token.text().to_owned())
    } else {
        fret_syntax::decode_string_literal(token.text())
    }
}

fn token_segment_name(segment: &ast::TokenSegment) -> Option<String> {
    match segment {
        ast::TokenSegment::Field(field) => Some(field.identifier()?.text().to_owned()),
        ast::TokenSegment::StringIndex(token) => fret_syntax::decode_string_literal(token.text()),
    }
}

fn resolve_ref<'a>(
    workspace: Option<&'a Index>,
    doc: &'a DocumentIndex,
    span: TextRange,
    expected_kind: Option<ReferenceKind>,
) -> Option<(&'a DocumentIndex, SyntaxNode, SymbolKind)> {
    let refs = doc.references();
    let end = refs.partition_point(|r| r.span.bytes.end <= span.end as usize);
    let reference = refs.get(end.checked_sub(1)?)?;
    if reference.span.bytes.start < span.start as usize {
        return None;
    }
    if expected_kind.is_some_and(|kind| reference.kind != kind) {
        return None;
    }
    let (target, _) = match workspace {
        Some(ws) => ws.resolve_reference(doc, reference)?,
        None => doc.resolve_reference(reference, |_, _| None).ok()??,
    };
    Some((target.index, target.syntax()?, target.symbol().kind))
}

fn is_color_type(ty: Option<ast::TypeExpr>) -> bool {
    ty.is_some_and(|ty| !ty.is_nullable() && ty.name().is_some_and(|name| path(&name) == "Color"))
}

fn find_local_tokens(root: &SyntaxNode, name_or_alias: &str) -> Option<ast::Tokens> {
    ast::Module::cast(root.clone())?.tokens().find(|decl| {
        decl.name().is_some_and(|name| path(&name) == name_or_alias)
            || decl
                .alias()
                .is_some_and(|alias| path(&alias) == name_or_alias)
    })
}

fn find_local_theme(root: &SyntaxNode, name: &str) -> Option<ast::Theme> {
    ast::Module::cast(root.clone())?.themes().find(|decl| {
        decl.name()
            .is_some_and(|decl_name| path(&decl_name) == name)
    })
}

fn find_token_field(tokens: &ast::Tokens, segments: &[String]) -> Option<ast::TokenField> {
    let (last, parents) = segments.split_last()?;
    if parents.is_empty() {
        return tokens.fields().find(|field| {
            field.key().and_then(|key| token_key_name(&key)).as_deref() == Some(last)
        });
    }
    let mut group = tokens.groups().find(|group| {
        group.key().and_then(|key| token_key_name(&key)).as_deref() == Some(parents[0].as_str())
    })?;
    for parent in &parents[1..] {
        let next = group.groups().find(|nested| {
            nested.key().and_then(|key| token_key_name(&key)).as_deref() == Some(parent.as_str())
        })?;
        group = next;
    }
    group
        .fields()
        .find(|field| field.key().and_then(|key| token_key_name(&key)).as_deref() == Some(last))
}

fn find_theme_field(theme: &ast::Theme, segments: &[String]) -> Option<Expr> {
    let (last, parents) = segments.split_last()?;
    if parents.is_empty() {
        return theme
            .fields()
            .find(|field| field.key().and_then(|key| token_key_name(&key)).as_deref() == Some(last))
            .and_then(|field| field.value());
    }
    let mut group = theme.groups().find(|group| {
        group.key().and_then(|key| token_key_name(&key)).as_deref() == Some(parents[0].as_str())
    })?;
    for parent in &parents[1..] {
        let next = group.groups().find(|nested| {
            nested.key().and_then(|key| token_key_name(&key)).as_deref() == Some(parent.as_str())
        })?;
        group = next;
    }
    group
        .fields()
        .find(|field| field.key().and_then(|key| token_key_name(&key)).as_deref() == Some(last))
        .and_then(|field| field.value())
}

fn resolve_token_declaration<'a>(
    workspace: Option<&'a Index>,
    doc: &'a DocumentIndex,
    query: &ast::Query,
) -> Option<(&'a DocumentIndex, String, Vec<String>, ast::TokenField)> {
    let token_path = query.path()?;
    let head: Vec<_> = token_path.head().collect();
    let first = head.first()?.text();
    if matches!(first, "env" | "view" | "container") {
        return None;
    }
    let segments: Vec<String> = token_path
        .segments()
        .map(|segment| token_segment_name(&segment))
        .collect::<Option<_>>()?;
    if segments.is_empty() {
        return None;
    }
    if let Some((target_doc, syntax, kind)) = resolve_ref(
        workspace,
        doc,
        token_path.syntax().range(),
        Some(ReferenceKind::Token),
    ) && kind == SymbolKind::Token
        && let Some(field) = ast::TokenField::cast(syntax)
    {
        let tokens = std::iter::successors(field.syntax().parent(), |node| node.parent())
            .find_map(|node| ast::Tokens::cast(node.clone()))?;
        let schema_name = path(&tokens.name()?);
        return Some((target_doc, schema_name, segments, field));
    }
    if head.len() == 1
        && let Some(tokens) = find_local_tokens(&doc.parse().root(), first)
        && let Some(field) = find_token_field(&tokens, &segments)
    {
        let schema_name = path(&tokens.name()?);
        return Some((doc, schema_name, segments, field));
    }
    None
}

fn resolve_theme_schema<'a>(
    workspace: Option<&'a Index>,
    doc: &'a DocumentIndex,
    theme: &ast::Theme,
) -> Option<(String, String)> {
    let schema = theme.schema()?;
    if let Some((target_doc, syntax, _)) =
        resolve_ref(workspace, doc, schema.syntax().range(), None)
        && let Some(tokens) = ast::Tokens::cast(syntax)
    {
        return Some((target_doc.uri().to_owned(), path(&tokens.name()?)));
    }
    let schema_text = path(&schema);
    if !schema_text.contains("::")
        && let Some(tokens) = find_local_tokens(&doc.parse().root(), &schema_text)
    {
        return Some((doc.uri().to_owned(), path(&tokens.name()?)));
    }
    None
}

fn resolve_theme_override<'a>(
    workspace: Option<&'a Index>,
    mut doc: &'a DocumentIndex,
    mut theme: ast::Theme,
    segments: &[String],
    remaining: &mut u8,
) -> Result<Option<(&'a DocumentIndex, Expr)>, ()> {
    loop {
        *remaining = remaining.checked_sub(1).ok_or(())?;
        if let Some(expr) = find_theme_field(&theme, segments) {
            return Ok(Some((doc, expr)));
        }
        let Some(base) = theme.base() else {
            return Ok(None);
        };
        if let Some((base_doc, syntax, _)) =
            resolve_ref(workspace, doc, base.syntax().range(), None)
            && let Some(base_theme) = ast::Theme::cast(syntax)
        {
            doc = base_doc;
            theme = base_theme;
            continue;
        }
        let base_text = path(&base);
        if !base_text.contains("::")
            && let Some(base_theme) = find_local_theme(&doc.parse().root(), &base_text)
        {
            theme = base_theme;
            continue;
        }
        // Unresolved base theme: cannot prove whether it overrides this token.
        return Err(());
    }
}

fn resolve_theme_name<'a>(
    workspace: Option<&'a Index>,
    doc: &'a DocumentIndex,
    name_expr: &ast::NameExpr,
) -> ThemeEntry<'a> {
    let Some(name) = name_expr.name() else {
        return ThemeEntry::Unknown;
    };
    if let Some((target_doc, syntax, _)) = resolve_ref(workspace, doc, name.syntax().range(), None)
    {
        if let Some(theme) = ast::Theme::cast(syntax.clone()) {
            let Some((schema_uri, schema_name)) =
                resolve_theme_schema(workspace, target_doc, &theme)
            else {
                return ThemeEntry::Unknown;
            };
            return ThemeEntry::Theme {
                doc: target_doc,
                schema_uri,
                schema_name,
                theme,
            };
        }
        if let Some(tokens) = ast::Tokens::cast(syntax)
            && let Some(schema_name) = tokens.name().map(|n| path(&n))
        {
            return ThemeEntry::ResetSchema {
                schema_uri: target_doc.uri().to_owned(),
                schema_name,
            };
        }
        return ThemeEntry::Unknown;
    }
    let text = path(&name);
    if !text.contains("::") {
        if let Some(theme) = find_local_theme(&doc.parse().root(), &text) {
            let Some((schema_uri, schema_name)) = resolve_theme_schema(workspace, doc, &theme)
            else {
                return ThemeEntry::Unknown;
            };
            return ThemeEntry::Theme {
                doc,
                schema_uri,
                schema_name,
                theme,
            };
        }
        if let Some(tokens) = find_local_tokens(&doc.parse().root(), &text)
            && let Some(schema_name) = tokens.name().map(|n| path(&n))
        {
            return ThemeEntry::ResetSchema {
                schema_uri: doc.uri().to_owned(),
                schema_name,
            };
        }
    }
    ThemeEntry::Unknown
}

fn collect_theme_branches<'a>(
    workspace: Option<&'a Index>,
    doc: &'a DocumentIndex,
    expr: &Expr,
    depth: usize,
) -> Vec<Vec<ThemeEntry<'a>>> {
    if depth >= 16 {
        return vec![vec![ThemeEntry::Unknown]];
    }
    match expr {
        Expr::Group(group) => group.expression().map_or_else(
            || vec![vec![ThemeEntry::Unknown]],
            |inner| collect_theme_branches(workspace, doc, &inner, depth + 1),
        ),
        Expr::Literal(lit) if lit.value().is_some_and(|tok| tok.text() == "null") => {
            vec![Vec::new()]
        }
        Expr::Name(name_expr) => vec![vec![resolve_theme_name(workspace, doc, name_expr)]],
        Expr::List(list) => {
            let mut stacks = vec![Vec::new()];
            for item in list.items() {
                let ast::ListItem::Value(value) = item else {
                    return vec![vec![ThemeEntry::Unknown]];
                };
                let choices = collect_theme_branches(workspace, doc, &value, depth + 1);
                if stacks.len().saturating_mul(choices.len()) > MAX_THEME_BRANCHES {
                    return vec![vec![ThemeEntry::Unknown]];
                }
                stacks = stacks
                    .into_iter()
                    .flat_map(|stack| {
                        choices.iter().map(move |choice| {
                            let mut next = stack.clone();
                            next.extend(choice.iter().cloned());
                            next
                        })
                    })
                    .collect();
            }
            stacks
        }
        Expr::Ternary(ternary) => {
            let mut branches = Vec::new();
            for branch in ternary.operands().skip(1) {
                branches.extend(collect_theme_branches(workspace, doc, &branch, depth + 1));
                if branches.len() > MAX_THEME_BRANCHES {
                    return vec![vec![ThemeEntry::Unknown]];
                }
            }
            if branches.is_empty() {
                vec![vec![ThemeEntry::Unknown]]
            } else {
                branches
            }
        }
        Expr::Match(choice) => {
            let mut branches = Vec::new();
            for arm in choice.arms() {
                let Some(value) = arm.value() else {
                    return vec![vec![ThemeEntry::Unknown]];
                };
                branches.extend(collect_theme_branches(workspace, doc, &value, depth + 1));
                if branches.len() > MAX_THEME_BRANCHES {
                    return vec![vec![ThemeEntry::Unknown]];
                }
            }
            if branches.is_empty() {
                vec![vec![ThemeEntry::Unknown]]
            } else {
                branches
            }
        }
        _ => vec![vec![ThemeEntry::Unknown]],
    }
}

enum NodeThemeDirective {
    Apply(Expr),
    Patch(ast::ThemePatch),
}

fn node_theme_directives(node: &ast::Node) -> Vec<NodeThemeDirective> {
    let mut out = Vec::new();
    for directive in node
        .directives()
        .chain(
            node.items()
                .filter_map(|item| ast::Directive::cast(item.syntax().clone())?.attachment()),
        )
        .filter(|directive| directive.builtin() == Some(BuiltinDirective::Theme))
    {
        let Some(payload) = directive.payload() else {
            continue;
        };
        for arg in payload.arguments() {
            if let Some(patch) = arg.patch() {
                out.push(NodeThemeDirective::Patch(patch));
            } else if arg
                .key()
                .and_then(|key| key.identifier())
                .is_some_and(|id| id.text() == "apply")
                && let Some(expr) = arg.value()
            {
                out.push(NodeThemeDirective::Apply(expr));
            }
        }
    }
    out
}

fn extend_theme_branches<'a>(
    workspace: Option<&'a Index>,
    doc: &'a DocumentIndex,
    base: &[Vec<ThemeEntry<'a>>],
    directives: &[NodeThemeDirective],
) -> Vec<Vec<ThemeEntry<'a>>> {
    let mut current: Vec<Vec<ThemeEntry<'a>>> = if base.is_empty() {
        vec![Vec::new()]
    } else {
        base.to_vec()
    };
    for directive in directives {
        match directive {
            NodeThemeDirective::Apply(expr) => {
                let additions = collect_theme_branches(workspace, doc, expr, 0);
                if current.len().saturating_mul(additions.len()) > MAX_THEME_BRANCHES {
                    return vec![vec![ThemeEntry::Unknown]];
                }
                current = current
                    .into_iter()
                    .flat_map(|stack| {
                        additions.iter().map(move |extra| {
                            let mut next = stack.clone();
                            next.extend(extra.iter().cloned());
                            next
                        })
                    })
                    .collect();
            }
            NodeThemeDirective::Patch(patch) => {
                for stack in &mut current {
                    stack.push(ThemeEntry::Patch {
                        doc,
                        patch: patch.clone(),
                    });
                }
            }
        }
    }
    current
}

fn find_patch_field(
    patch: &ast::ThemePatch,
    schema_name: &str,
    segments: &[String],
    prefix: &[String],
) -> Option<Expr> {
    for entry in patch.entries() {
        let Some(entry_path) = entry.path() else {
            continue;
        };
        let head = entry_path
            .head()
            .map(|tok| {
                if tok.kind() == K::Ident {
                    Some(tok.text().to_owned())
                } else {
                    fret_syntax::decode_string_literal(tok.text())
                }
            })
            .collect::<Option<Vec<_>>>()?;
        let tail = entry_path
            .segments()
            .map(|seg| token_segment_name(&seg))
            .collect::<Option<Vec<_>>>()?;
        if entry.has_dollar() || head.len() > 1 {
            if !prefix.is_empty() {
                continue;
            }
            let matches_schema = head.last().is_some_and(|s| s == schema_name);
            if matches_schema && tail == segments {
                return entry.value();
            }
            if matches_schema
                && segments.starts_with(&tail)
                && let Some(group) = entry.group()
                && let Some(found) =
                    find_patch_field(&group, schema_name, &segments[tail.len()..], &[])
            {
                return Some(found);
            }
        } else {
            let mut full = prefix.to_vec();
            full.extend(head);
            full.extend(tail);
            if full == segments
                && let Some(val) = entry.value()
            {
                return Some(val);
            }
            if segments.starts_with(&full)
                && let Some(group) = entry.group()
                && let Some(found) = find_patch_field(&group, schema_name, segments, &full)
            {
                return Some(found);
            }
        }
    }
    None
}

fn expr_color_visible<'a>(
    workspace: Option<&'a Index>,
    doc: &'a DocumentIndex,
    expr: &Expr,
    active_themes: &[ThemeEntry<'a>],
    remaining: &mut u8,
) -> Option<bool> {
    *remaining = remaining.checked_sub(1)?;
    match expr {
        Expr::Group(group) => expr_color_visible(
            workspace,
            doc,
            &group.expression()?,
            active_themes,
            remaining,
        ),
        Expr::Literal(value) => literal_color_visible(value),
        Expr::DotEnum(dot) => {
            if dot
                .member()
                .is_some_and(|token| token.text() == "transparent")
            {
                Some(false)
            } else {
                None
            }
        }
        Expr::Call(call) => {
            let name = call.name()?;
            let func = name.syntax().text().trim();
            let args: Vec<Expr> = call
                .arguments()
                .map(|arg| arg.value())
                .collect::<Option<_>>()?;
            match func {
                "rgba" | "srgba" | "linear_rgba" if args.len() == 4 => {
                    let alpha = literal_number(&args[3])?;
                    Some(alpha > 0.0)
                }
                "oklch" if args.len() == 3 => Some(true),
                "oklch" if args.len() == 4 => {
                    let alpha = literal_number(&args[3])?;
                    Some(alpha > 0.0)
                }
                "with_alpha" if args.len() == 2 => {
                    let _base =
                        expr_color_visible(workspace, doc, &args[0], active_themes, remaining)?;
                    let alpha = literal_number(&args[1])?;
                    Some(alpha > 0.0)
                }
                "mix_color" if args.len() == 3 => {
                    let left =
                        expr_color_visible(workspace, doc, &args[0], active_themes, remaining)?;
                    let right =
                        expr_color_visible(workspace, doc, &args[1], active_themes, remaining)?;
                    let t = literal_number(&args[2])?;
                    if t <= 0.0 {
                        Some(left)
                    } else if t >= 1.0 {
                        Some(right)
                    } else {
                        Some(left || right)
                    }
                }
                _ => None,
            }
        }
        Expr::Token(query) => {
            let (target_doc, schema_name, segments, field) =
                resolve_token_declaration(workspace, doc, query)?;
            if !is_color_type(field.type_expr()) {
                return None;
            }
            for (idx, entry) in active_themes.iter().enumerate().rev() {
                match entry {
                    ThemeEntry::Unknown => return None,
                    ThemeEntry::Patch {
                        doc: patch_doc,
                        patch,
                    } => {
                        if let Some(override_expr) =
                            find_patch_field(patch, &schema_name, &segments, &[])
                        {
                            return expr_color_visible(
                                workspace,
                                patch_doc,
                                &override_expr,
                                &active_themes[..idx],
                                remaining,
                            );
                        }
                    }
                    ThemeEntry::ResetSchema {
                        schema_uri,
                        schema_name: target_schema,
                    } if schema_uri == target_doc.uri() && target_schema == &schema_name => {
                        break;
                    }
                    ThemeEntry::Theme {
                        doc: theme_doc,
                        schema_uri,
                        schema_name: target_schema,
                        theme,
                    } if schema_uri == target_doc.uri() && target_schema == &schema_name => {
                        match resolve_theme_override(
                            workspace,
                            theme_doc,
                            theme.clone(),
                            &segments,
                            remaining,
                        ) {
                            Ok(Some((override_doc, override_expr))) => {
                                return expr_color_visible(
                                    workspace,
                                    override_doc,
                                    &override_expr,
                                    active_themes,
                                    remaining,
                                );
                            }
                            Ok(None) => {}
                            Err(()) => return None,
                        }
                    }
                    _ => {}
                }
            }
            let default_value = field.value()?;
            expr_color_visible(
                workspace,
                target_doc,
                &default_value,
                active_themes,
                remaining,
            )
        }
        _ => None,
    }
}

#[cfg(test)]
pub(crate) fn hints(index: &DocumentIndex, source: &Source, visible: ByteSpan) -> Vec<InlayHint> {
    hints_in_workspace(None, index, source, visible)
}

pub(crate) fn hints_in_workspace(
    workspace: Option<&Index>,
    index: &DocumentIndex,
    source: &Source,
    visible: ByteSpan,
) -> Vec<InlayHint> {
    if index.parse().revision() != Some("1")
        || !index.parse().is_ok()
        || visible.start >= visible.end
    {
        return Vec::new();
    }
    let mut hints = Vec::new();
    let root = index.parse().root();
    walk_hints(workspace, index, source, visible, &root, &[], &mut hints);
    hints.sort_by_key(|hint| (hint.position.line, hint.position.character));
    hints
}

fn walk_hints<'a>(
    workspace: Option<&'a Index>,
    doc: &'a DocumentIndex,
    source: &Source,
    visible: ByteSpan,
    owner: &SyntaxNode,
    active_themes: &[Vec<ThemeEntry<'a>>],
    hints: &mut Vec<InlayHint>,
) {
    let span = bytes(owner.range());
    if span.end < visible.start || span.start >= visible.end {
        return;
    }
    let extended_themes;
    let node_themes = if let Some(node) = ast::Node::cast(owner.clone()) {
        let apply_exprs = node_theme_directives(&node);
        if apply_exprs.is_empty() {
            active_themes
        } else {
            extended_themes = extend_theme_branches(workspace, doc, active_themes, &apply_exprs);
            &extended_themes
        }
    } else {
        active_themes
    };

    let properties_entry = if let Some(node) = ast::Node::cast(owner.clone()) {
        let tag = node.name().map(|name| path(&name));
        let properties = node_properties(&node, tag.as_deref() == Some("text"));
        Some((tag, properties))
    } else if matches!(
        owner.kind(),
        K::SkinBody | K::SkinLeafBody | K::ModPartBody | K::WhenBlock | K::WhenElse
    ) || (owner.kind() == K::Body
        && owner.parent().is_some_and(|arm| {
            arm.kind() == K::NodeArm && arm.parent().is_some_and(|m| m.kind() == K::SkinMatch)
        }))
    {
        Some((None, skin_properties(owner)))
    } else {
        None
    };

    if let Some((tag, properties)) = properties_entry {
        let ctx = EvalContext {
            workspace,
            doc,
            themes: node_themes,
        };
        for property in &properties {
            let anchor = spelling(property.value.syntax()).1.end;
            if anchor < visible.start || anchor >= visible.end {
                continue;
            }
            let Some((label, detail)) = cost(ctx, tag.as_deref(), property, &properties) else {
                continue;
            };
            let Some(position) = range(
                source,
                ByteSpan {
                    start: anchor,
                    end: anchor,
                },
            ) else {
                continue;
            };
            hints.push(InlayHint {
                position: position.start,
                label: label.to_owned().into(),
                kind: None,
                text_edits: None,
                tooltip: Some(InlayHintTooltip::String(detail.to_owned())),
                padding_left: Some(true),
                padding_right: None,
                data: None,
            });
        }
    }

    for child in owner.children() {
        walk_hints(workspace, doc, source, visible, &child, node_themes, hints);
    }
}

fn node_properties(node: &ast::Node, text: bool) -> Vec<Property> {
    node.actuals()
        .iter()
        .flat_map(ast::Actuals::arguments)
        .enumerate()
        .filter_map(|(position, actual)| {
            if let Some(binding) = actual.binding() {
                if binding.mode() != Some(BindingMode::Read) {
                    return None;
                }
                return Some(Property {
                    name: actual.key()?.identifier()?.text().to_owned(),
                    value: binding.expression()?,
                });
            }
            (text && position == 0).then_some(())?;
            Some(Property {
                name: "value".into(),
                value: actual.expression()?,
            })
        })
        .collect()
}

fn skin_properties(owner: &SyntaxNode) -> Vec<Property> {
    ast::children::<ast::Property>(owner)
        .filter_map(|property| {
            Some(Property {
                name: property.key()?.identifier()?.text().to_owned(),
                value: property.value()?,
            })
        })
        .collect()
}

fn literal_number(expr: &Expr) -> Option<f64> {
    match expr {
        Expr::Prefix(prefix) if prefix.operator()?.kind() == K::Minus => {
            return Some(-literal_number(&prefix.operand()?)?);
        }
        Expr::Group(group) => return literal_number(&group.expression()?),
        Expr::Literal(_) => {}
        _ => return None,
    }
    let Expr::Literal(value) = expr else {
        return None;
    };
    let token = value
        .value()
        .filter(|token| token.kind() == K::NumCandidate)?;
    let text = token.text();
    let (text, scale) = text.strip_suffix('%').map_or_else(
        || {
            (
                text.trim_end_matches(|character: char| character.is_ascii_alphabetic()),
                1.0,
            )
        },
        |number| (number, 0.01),
    );
    let number = text.replace('_', "").parse::<f64>().ok()? * scale;
    number.is_finite().then_some(number)
}

fn string_literal(value: &Expr) -> Option<String> {
    let Expr::Literal(value) = value else {
        return None;
    };
    let token = value.value()?;
    fret_syntax::decode_string_literal(token.text())
}

type Hint = (&'static str, &'static str);

fn cost(
    ctx: EvalContext<'_>,
    tag: Option<&str>,
    property: &Property,
    properties: &[Property],
) -> Option<Hint> {
    if property.is_null() {
        return None;
    }
    match property.name.as_str() {
        "isolation" if !property.is_variant("auto") => {
            if property.is_variant("isolate") {
                Some((
                    "⚠ offscreen isolation",
                    "An explicit isolated layer reserves an offscreen surface when painted.",
                ))
            } else {
                Some((
                    "⚠ possible offscreen isolation",
                    "A resolved .isolate value requests an offscreen surface.",
                ))
            }
        }
        "blend_mode" if !property.is_variant("normal") => {
            if matches!(property.value, Expr::DotEnum(_)) {
                Some((
                    "⚠ offscreen isolation",
                    "Non-default blending requires an isolated paint group.",
                ))
            } else {
                Some((
                    "⚠ possible offscreen isolation",
                    "The resolved blend mode can require an isolated paint group.",
                ))
            }
        }
        "opacity" if property.number().is_none_or(|value| value < 1.0) => Some((
            "⚠ group opacity may isolate",
            "Opacity below one requires an offscreen layer when painted descendants or overlays overlap.",
        )),
        "backdrop_blur" => match property.number() {
            Some(value) if value <= 0.0 => None,
            Some(_) => Some((
                "⚠ backdrop-blur capture",
                "A positive backdrop radius requires a scene capture and filter pass.",
            )),
            None => Some((
                "⚠ backdrop-blur may capture",
                "A positive resolved radius requires a scene capture and filter pass.",
            )),
        },
        "bg" if property.visible_color(ctx) == Some(true)
            && tag.is_none_or(|tag| {
                matches!(
                    tag,
                    "row" | "col" | "flow" | "stack" | "grid" | "grid_lanes" | "frame" | "text"
                )
            })
            && !properties
                .iter()
                .any(|prop| quad_cost(prop).is_some() || compositing_or_transform(prop)) =>
        {
            Some((
                "✓ fs_simple candidate",
                "A visible flat background with zero border widths, square corners and no decoration is eligible for fs_simple. Actual cascade, transforms and paint geometry determine the pipeline.",
            ))
        }
        "font_numeric" if property.is_variant("tabular") => tabular_hint(tag, properties),
        _ => quad_cost(property),
    }
}

fn quad_cost(property: &Property) -> Option<Hint> {
    if property.is_null() {
        return None;
    }
    let key = property.name.as_str();
    let positive = || property.number().is_none_or(|value| value > 0.0);
    let border = || match &property.value {
        Expr::Record(record) => record
            .fields()
            .find(|field| {
                field
                    .key()
                    .and_then(|key| key.identifier())
                    .is_some_and(|key| key.text() == "width")
            })
            .and_then(|field| literal_number(&field.value()?))
            .is_none_or(|width| width > 0.0),
        _ => true,
    };
    if (key == "radius"
        || key.starts_with("radius_")
        || (key.starts_with("border_") && key.ends_with("_width")))
        && positive()
        || matches!(
            key,
            "border" | "border_start" | "border_end" | "border_top" | "border_bottom"
        ) && border()
    {
        return Some((
            "⚠ fs_main if contour visible",
            "Positive resolved border widths or corner radii require the full quad shader for painted quads.",
        ));
    }
    match key {
        "border_style" if !property.is_variant("solid") => Some((
            "⚠ fs_main border",
            "Dashed borders require quad decoration.",
        )),
        "bg_image" | "box_shadow"
            if !property.is_variant("none")
                && !matches!(&property.value, Expr::List(list) if list.items().next().is_none()) =>
        {
            Some((
                "⚠ fs_main decoration",
                "A non-empty gradient or shadow list requires the full quad shader.",
            ))
        }
        "outline" if border() => Some((
            "⚠ fs_main if ring visible",
            "A visible focus ring with positive width requires quad decoration.",
        )),
        _ => None,
    }
}

fn compositing_or_transform(property: &Property) -> bool {
    if property.is_null() {
        return false;
    }
    match property.name.as_str() {
        "isolation" => !property.is_variant("auto"),
        "blend_mode" => !property.is_variant("normal"),
        "backdrop_blur" => property.number().is_none_or(|radius| radius > 0.0),
        "opacity" => property.number() != Some(1.0),
        "scale" | "scale_x" | "scale_y" => property.number() != Some(1.0),
        "x" | "y" | "rotate" => property.number() != Some(0.0),
        "transform" => true,
        _ => false,
    }
}

fn tabular_hint(tag: Option<&str>, properties: &[Property]) -> Option<Hint> {
    if properties.iter().any(|prop| match prop.name.as_str() {
        "text_align" => !prop.is_variant("start"),
        "direction" => !prop.is_variant("ltr") && !prop.is_variant("auto"),
        "letter_spacing" => prop.number() != Some(0.0),
        "text_outline" | "text_shadow" | "text_style" => !prop.is_null(),
        "font_family" | "lang" => prop
            .string()
            .is_some_and(|text| text.len() > MAX_COUNTER_BYTES),
        _ => false,
    }) {
        return None;
    }
    if tag.is_some_and(|tag| tag != "text") {
        return None;
    }
    let value = properties
        .iter()
        .find(|prop| prop.name == "value")
        .map(|prop| &prop.value);
    match value.and_then(string_literal) {
        Some(text) if numeric_ascii(&text) => Some((
            "✓ tabular-ascii fastpath candidate",
            "This counter fits the numeric ASCII repertoire. The font probe, resolved text style and available line width determine fast-path eligibility.",
        )),
        Some(_) => None,
        None => Some((
            "tabular-ascii if numeric",
            "Tabular digits can use the fast path for short ASCII counters. Content, font probe, resolved text style and available line width must qualify.",
        )),
    }
}

fn numeric_ascii(text: &str) -> bool {
    if text.is_empty() || text.len() > MAX_COUNTER_BYTES || text.trim() != text {
        return false;
    }
    let mut digit = false;
    let mut suffix = 0;
    let mut space = false;
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' => suffix += 1,
            b' ' if suffix == 0 && !space => (),
            b'0'..=b'9' | b'.' | b'-' | b'+' | b':' | b'%' | b'/' if suffix == 0 => {
                digit |= byte.is_ascii_digit()
            }
            _ => return false,
        }
        space = byte == b' ';
    }
    digit && suffix <= 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_repertoire_matches_counter_constraints() {
        for text in ["123", "-1.25 ms", "12:34", "99%", "1/2"] {
            assert!(numeric_ascii(text), "{text}");
        }
        for text in [
            "",
            "123 ",
            "123  ms",
            "12 units",
            "123ms4",
            "数字123",
            "abc",
            "1\n2",
        ] {
            assert!(!numeric_ascii(text), "{text}");
        }
    }

    #[test]
    fn styles_and_dynamic_costs_are_advisory() {
        let text = "@fret(1)\ntokens Palette { blur: Length = 4dp }\nskin Panel { backdrop_blur: $Palette.blur; isolation: .auto; when .hover { opacity: 0.5 } }\nexport component Main() { text(\"12\", font_numeric: .tabular, text_align: .center) }\n";
        let source = Source::new("panel.fret", text);
        let index = DocumentIndex::new(source.uri(), text);
        let hints = hints(
            &index,
            &source,
            ByteSpan {
                start: 0,
                end: text.len(),
            },
        );
        let labels: Vec<_> = hints
            .iter()
            .filter_map(|hint| match &hint.label {
                tower_lsp_server::ls_types::InlayHintLabel::String(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            labels,
            ["⚠ backdrop-blur may capture", "⚠ group opacity may isolate"]
        );
    }

    #[test]
    fn visible_color_resolves_declared_tokens_constructors_and_active_themes() {
        let text = r#"@fret(1)
tokens Palette {
    clear: Color = #0000
    clear_alias: Color = $Palette.clear
    zero_srgba: Color = srgba(1.0, 0.0, 0.0, 0.0)
    zero_rgba: Color = rgba(1.0, 0.0, 0.0, 0.0)
    zero_oklch: Color = oklch(0.5, 0.1, 20deg, 0.0)
    opaque_oklch: Color = oklch(0.5, 0.1, 20deg)
    length_tok: Length = 8dp
}
theme solid for Palette {
    clear = #112233
}
theme transparent_override for Palette {
    opaque_oklch = #00000000
}
export component Main() {
    col {
        row(bg: $Unknown.surface)
        row(bg: $Palette.length_tok)
        row(bg: $Palette.clear)
        row(bg: $Palette.clear_alias)
        row(bg: $Palette.zero_srgba)
        row(bg: $Palette.zero_rgba)
        row(bg: $Palette.zero_oklch)
        row(bg: $Palette.opaque_oklch)
        col() @theme(apply: solid) {
            row(bg: $Palette.clear)
            row(bg: $Palette.clear_alias)
        }
        col() @theme(apply: transparent_override) {
            row(bg: $Palette.opaque_oklch)
        }
        col() @theme(apply: UnknownTheme) {
            row(bg: $Palette.opaque_oklch)
        }
    }
}
"#;
        let source = Source::new("colors.fret", text);
        let index = DocumentIndex::new(source.uri(), text);
        let all = hints(
            &index,
            &source,
            ByteSpan {
                start: 0,
                end: text.len(),
            },
        );
        let fs_simple_lines: Vec<u32> = all
            .iter()
            .filter_map(|hint| match &hint.label {
                tower_lsp_server::ls_types::InlayHintLabel::String(label)
                    if label.contains("fs_simple") =>
                {
                    Some(hint.position.line)
                }
                _ => None,
            })
            .collect();
        let line_of =
            |needle: &str| text.lines().position(|line| line.contains(needle)).unwrap() as u32;
        let second_clear = text
            .lines()
            .enumerate()
            .filter(|(_, line)| line.contains("row(bg: $Palette.clear)"))
            .nth(1)
            .unwrap()
            .0 as u32;
        let second_alias = text
            .lines()
            .enumerate()
            .filter(|(_, line)| line.contains("row(bg: $Palette.clear_alias)"))
            .nth(1)
            .unwrap()
            .0 as u32;
        assert_eq!(
            fs_simple_lines,
            vec![
                line_of("row(bg: $Palette.opaque_oklch)"),
                second_clear,
                second_alias,
            ],
            "{all:#?}"
        );
    }
}
