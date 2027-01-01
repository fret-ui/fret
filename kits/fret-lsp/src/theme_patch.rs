//! Shared static `@theme(patch: { ... })` token-identity resolution for `color` and `inlay`.
use fret_syntax::{
    BuiltinDirective, SyntaxKind as K, SyntaxNode, TextRange,
    ast::{self, AstNode, Expr},
};
use fret_tooling::semantic::{DocumentIndex, ReferenceKind, SymbolKind};

use crate::{
    index::Index,
    syntax::{ancestors, path},
};

/// Canonical identity of a user token field, independent of local schema aliases.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TokenIdentity {
    pub(crate) schema_uri: String,
    pub(crate) schema_name: String,
    pub(crate) segments: Vec<String>,
}

/// Tri-state result of looking up a token in enclosing `@theme(patch: { ... })` directives.
#[derive(Clone, Debug)]
pub(crate) enum PatchLookup<'a> {
    Overridden { doc: &'a DocumentIndex, expr: Expr },
    NotPatched,
}

pub(crate) fn token_key_name(key: &ast::TokenKey) -> Option<String> {
    let token = key.spelling()?;
    if token.kind() == K::Ident {
        Some(token.text().to_owned())
    } else {
        fret_syntax::decode_string_literal(token.text())
    }
}

pub(crate) fn token_segment_name(segment: &ast::TokenSegment) -> Option<String> {
    match segment {
        ast::TokenSegment::Field(field) => Some(field.identifier()?.text().to_owned()),
        ast::TokenSegment::StringIndex(token) => fret_syntax::decode_string_literal(token.text()),
    }
}

pub(crate) fn token_path_parts(token_path: &ast::TokenPath) -> Option<(Vec<String>, Vec<String>)> {
    let head = token_path
        .head()
        .map(|tok| {
            if tok.kind() == K::Ident {
                Some(tok.text().to_owned())
            } else {
                fret_syntax::decode_string_literal(tok.text())
            }
        })
        .collect::<Option<Vec<_>>>()?;
    let segments = token_path
        .segments()
        .map(|seg| token_segment_name(&seg))
        .collect::<Option<Vec<_>>>()?;
    Some((head, segments))
}

pub(crate) fn find_local_tokens(root: &SyntaxNode, name_or_alias: &str) -> Option<ast::Tokens> {
    ast::Module::cast(root.clone())?.tokens().find(|decl| {
        decl.name().is_some_and(|name| path(&name) == name_or_alias)
            || decl
                .alias()
                .is_some_and(|alias| path(&alias) == name_or_alias)
    })
}

pub(crate) fn find_token_field(
    tokens: &ast::Tokens,
    segments: &[String],
) -> Option<ast::TokenField> {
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

pub(crate) fn resolve_ref<'a>(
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
    Some((target.index(), target.syntax()?, target.symbol().kind()))
}

/// Resolves a `$Schema.path` query to its declaring document, canonical schema identity, and field.
pub(crate) fn resolve_query_declaration<'a>(
    workspace: Option<&'a Index>,
    doc: &'a DocumentIndex,
    query: &ast::Query,
) -> Option<(&'a DocumentIndex, TokenIdentity, ast::TokenField)> {
    let token_path = query.path()?;
    let (head, segments) = token_path_parts(&token_path)?;
    let first = head.first()?;
    if matches!(first.as_str(), "env" | "view" | "container") || segments.is_empty() {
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
        let tokens = ancestors(field.syntax()).find_map(|node| ast::Tokens::cast(node.clone()))?;
        let schema_name = path(&tokens.name()?);
        return Some((
            target_doc,
            TokenIdentity {
                schema_uri: target_doc.uri().to_owned(),
                schema_name,
                segments,
            },
            field,
        ));
    }
    if head.len() == 1
        && let Some(tokens) = find_local_tokens(&doc.parse().root(), first)
        && let Some(field) = find_token_field(&tokens, &segments)
    {
        let schema_name = path(&tokens.name()?);
        return Some((
            doc,
            TokenIdentity {
                schema_uri: doc.uri().to_owned(),
                schema_name,
                segments,
            },
            field,
        ));
    }
    None
}

/// Resolves a schema head (e.g. `["theme"]`, `["Palette"]`, or `["pkg", "Palette"]`)
/// in `doc` to `(schema_uri, canonical_schema_name)`.
pub(crate) fn resolve_schema_head(
    workspace: Option<&Index>,
    doc: &DocumentIndex,
    head: &[String],
    span: TextRange,
) -> Option<(String, String)> {
    if head.is_empty() {
        return None;
    }
    // 1. Check semantic references if present on the token path.
    if let Some((target_doc, syntax, kind)) = resolve_ref(workspace, doc, span, None) {
        if let Some(tokens) = ast::Tokens::cast(syntax.clone())
            && let Some(name) = tokens.name()
        {
            return Some((target_doc.uri().to_owned(), path(&name)));
        }
        if kind == SymbolKind::Token
            && let Some(tokens) =
                ancestors(&syntax).find_map(|node| ast::Tokens::cast(node.clone()))
            && let Some(name) = tokens.name()
        {
            return Some((target_doc.uri().to_owned(), path(&name)));
        }
    }
    // 2. Local schema declaration by canonical name or `as <alias>`.
    if head.len() == 1
        && let Some(tokens) = find_local_tokens(&doc.parse().root(), &head[0])
        && let Some(name) = tokens.name()
    {
        return Some((doc.uri().to_owned(), path(&name)));
    }
    // 3. Imported schema or alias visible in `doc` via workspace index.
    let joined = head.join("::");
    if let Some(ws) = workspace
        && let Ok(uri) = fret_data::asset::AssetUri::new(doc.uri())
    {
        for imported in ws.imported_symbols(&uri, span.start as usize) {
            if !matches!(
                imported.declaration.symbol().kind(),
                SymbolKind::TokenSchema | SymbolKind::TokenAlias
            ) {
                continue;
            }
            let matches = imported.spelling == joined
                || (head.len() == 1
                    && imported
                        .spelling
                        .rsplit_once("::")
                        .is_some_and(|(ns, _)| ns == head[0]));
            if matches
                && let Some(syntax) = imported.declaration.syntax()
                && let Some(tokens) = ast::Tokens::cast(syntax)
                && let Some(name) = tokens.name()
            {
                return Some((imported.declaration.index().uri().to_owned(), path(&name)));
            }
        }
    }
    // 4. Fallback for unresolved cross-document schemas: compare by last segment name.
    Some((String::new(), head.last()?.clone()))
}

/// Looks up `target` inside a single `@theme(patch: { ... })` block, respecting schema aliases.
pub(crate) fn find_patch_entry(
    workspace: Option<&Index>,
    patch_doc: &DocumentIndex,
    patch: &ast::ThemePatch,
    target: &TokenIdentity,
    prefix: &[String],
) -> Option<Expr> {
    let mut matched = None;
    for entry in patch.entries() {
        let Some(entry_path) = entry.path() else {
            continue;
        };
        let Some((head, tail)) = token_path_parts(&entry_path) else {
            continue;
        };
        if entry.has_dollar() || head.len() > 1 {
            if !prefix.is_empty() {
                continue;
            }
            let Some((uri, canonical)) =
                resolve_schema_head(workspace, patch_doc, &head, entry_path.syntax().range())
            else {
                continue;
            };
            let schema_matches =
                canonical == target.schema_name && (uri.is_empty() || uri == target.schema_uri);
            if !schema_matches {
                continue;
            }
            if tail == target.segments
                && let Some(val) = entry.value()
            {
                matched = Some(val);
            } else if target.segments.starts_with(&tail)
                && let Some(group) = entry.group()
                && let Some(found) = find_patch_entry(
                    workspace,
                    patch_doc,
                    &group,
                    &TokenIdentity {
                        schema_uri: target.schema_uri.clone(),
                        schema_name: target.schema_name.clone(),
                        segments: target.segments[tail.len()..].to_vec(),
                    },
                    &[],
                )
            {
                matched = Some(found);
            }
        } else {
            let mut full = prefix.to_vec();
            full.extend(head);
            full.extend(tail);
            if full == target.segments
                && let Some(val) = entry.value()
            {
                matched = Some(val);
            } else if target.segments.starts_with(&full)
                && let Some(group) = entry.group()
                && let Some(found) = find_patch_entry(workspace, patch_doc, &group, target, &full)
            {
                matched = Some(found);
            }
        }
    }
    matched
}

/// Finds the innermost enclosing `@theme(patch: { ... })` override for `query_node`,
/// skipping any patch that encloses `query_node` inside its own RHS expression.
pub(crate) fn enclosing_patch_override<'a>(
    workspace: Option<&'a Index>,
    doc: &'a DocumentIndex,
    query_node: &SyntaxNode,
    target: &TokenIdentity,
) -> PatchLookup<'a> {
    let query_range = query_node.range();
    for ancestor in ancestors(query_node) {
        let Some(node) = ast::Node::cast(ancestor.clone()) else {
            continue;
        };
        let patches: Vec<_> = node
            .directives()
            .chain(
                node.items()
                    .filter_map(|item| ast::Directive::cast(item.syntax().clone())?.attachment()),
            )
            .filter(|directive| directive.builtin() == Some(BuiltinDirective::Theme))
            .filter_map(|directive| directive.theme_patch())
            .collect();
        for patch in patches.into_iter().rev() {
            let patch_range = patch.syntax().range();
            if patch_range.start <= query_range.start && query_range.end <= patch_range.end {
                continue;
            }
            if let Some(expr) = find_patch_entry(workspace, doc, &patch, target, &[]) {
                return PatchLookup::Overridden { doc, expr };
            }
        }
    }
    PatchLookup::NotPatched
}
