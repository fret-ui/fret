use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use fret_cli::dtcg::source::{Module, location};
use fret_data::asset::AssetUri;
use fret_tooling::{
    DocumentIndex,
    semantic::{ReferenceKind, SymbolKind, SymbolSite},
    syntax::{
        SyntaxKind as K,
        ast::{self, AstNode},
        decode_string_literal,
    },
};

use super::catalog::PatternKey;
use crate::{CliResult, files::Files};

const MAX_ALIAS_DEPTH: usize = 128;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Call {
    pub(super) location: String,
    pub(super) key: PatternKey,
    pub(super) parameters: BTreeSet<String>,
    pub(super) args: BTreeSet<String>,
    pub(super) inline: BTreeSet<String>,
}

pub(super) fn source_entries(
    files: &mut Files,
    path: &Path,
) -> CliResult<(Vec<AssetUri>, AssetUri)> {
    let (uris, directory) = files.project_uris(path)?;
    let root = if directory {
        // A file URI at the input directory carries its package identity even
        // for a manifestless project or a scan that also finds nested packages.
        files.project_uri(&dunce::canonicalize(path)?.join("fret.toml"))?
    } else {
        files.project_uri(path)?
    };
    Ok((uris, root))
}

pub(super) struct Calls<'a> {
    modules: BTreeMap<&'a str, (&'a Module, OnceCell<DocumentIndex>)>,
}

impl<'a> Calls<'a> {
    pub(super) fn new(modules: &'a BTreeMap<AssetUri, Module>) -> Self {
        Self {
            modules: modules
                .iter()
                .map(|(uri, module)| (uri.as_str(), (module, OnceCell::new())))
                .collect(),
        }
    }

    pub(super) fn in_module<'b>(
        &'b self,
        uri: &'b AssetUri,
    ) -> impl Iterator<Item = CliResult<Call>> + 'b {
        let uri = uri.as_str();
        let syntax = self.modules[uri].0.syntax().syntax();
        syntax.descendants().filter_map(move |node| {
            let call = ast::CallExpr::cast(node)?;
            let name = call.name()?;
            let mut segments = name.segments();
            let name = segments.next()?;
            (name.text() == "t" && segments.next().is_none()).then(|| {
                self.read_call(uri, &call, location(uri, syntax.text(), name.range().start))
            })
        })
    }

    fn read_call(&self, uri: &str, call: &ast::CallExpr, location: String) -> CliResult<Call> {
        let mut args = call.arguments();
        let key = args
            .next()
            .and_then(|arg| self.constant_string(uri, arg.value()?, 0))
            .filter(|key| !key.is_empty())
            .ok_or_else(|| format!("{location}: expected a constant string localization key"))?;
        let (name, attribute) = key
            .split_once('.')
            .map_or((key.as_str(), None), |(name, attr)| (name, Some(attr)));
        let mut parameters = BTreeSet::new();
        let mut argument_names = BTreeSet::new();
        let mut inline_names = BTreeSet::new();
        let mut seen = BTreeSet::new();
        for arg in args {
            let name = arg.key().and_then(|key| key.identifier());
            let name = name.as_ref().map(|token| token.text());
            if !matches!(name, Some("args" | "inline"))
                || !seen.insert(name.unwrap_or_default().to_owned())
            {
                return Err(format!(
                    "{location}: expected one `args` and one `inline` record at most"
                )
                .into());
            }
            let target = if name == Some("inline") {
                &mut inline_names
            } else {
                &mut argument_names
            };
            for name in self
                .argument_fields(uri, arg.value(), 0)
                .map_err(|error| format!("{location}: {error}"))?
            {
                if !parameters.insert(name.clone()) {
                    return Err(format!("{location}: duplicate localization field `{name}`").into());
                }
                target.insert(name);
            }
        }
        Ok(Call {
            location,
            key: PatternKey::new(name, attribute),
            parameters,
            args: argument_names,
            inline: inline_names,
        })
    }

    fn index(&self, uri: &str) -> Option<&DocumentIndex> {
        let (module, index) = self.modules.get(uri)?;
        Some(index.get_or_init(|| DocumentIndex::new(uri, module.syntax().syntax().text())))
    }

    fn resolve(&self, uri: &str, name: &ast::Name, kind: ReferenceKind) -> Option<SymbolSite<'_>> {
        let index = self.index(uri)?;
        let range = name.segments().last()?.range();
        let reference = index.references().iter().find(|reference| {
            reference.kind == kind
                && reference.span.bytes.start == range.start as usize
                && reference.span.bytes.end == range.end as usize
        })?;
        let (declaration, _) = index
            .resolve_reference(reference, |from, path| {
                let (module, _) = self.modules.get(from.uri())?;
                self.index(module.imports().get(path)?.as_str())
            })
            .ok()??;
        Some(declaration)
    }

    fn constant_string(&self, uri: &str, expr: ast::Expr, depth: usize) -> Option<String> {
        if depth == MAX_ALIAS_DEPTH {
            return None;
        }
        match ungroup(expr)? {
            ast::Expr::Literal(literal) => decode_string_literal(literal.value()?.text()),
            ast::Expr::Name(reference) => {
                let declaration = self.resolve(uri, &reference.name()?, ReferenceKind::Value)?;
                if declaration.symbol().kind() != SymbolKind::Constant {
                    return None;
                }
                let value = ast::child(&declaration.syntax()?)?;
                self.constant_string(declaration.index().uri(), value, depth + 1)
            }
            _ => None,
        }
    }

    fn argument_fields(
        &self,
        uri: &str,
        expr: Option<ast::Expr>,
        depth: usize,
    ) -> Result<Vec<String>, &'static str> {
        const EXPECTED_RECORD: &str = "expected a localization argument record";
        if depth == MAX_ALIAS_DEPTH {
            return Err(EXPECTED_RECORD);
        }
        match expr.and_then(ungroup).ok_or(EXPECTED_RECORD)? {
            ast::Expr::Record(record) => record
                .items()
                .map(|item| match item {
                    ast::RecordEntry::Field(field) => {
                        field.key().map(field_name).ok_or(EXPECTED_RECORD)
                    }
                    ast::RecordEntry::Spread(_) => Err("expected explicit localization fields"),
                })
                .collect(),
            ast::Expr::Name(reference) => {
                let declaration = reference
                    .name()
                    .and_then(|name| self.resolve(uri, &name, ReferenceKind::Value))
                    .ok_or(EXPECTED_RECORD)?;
                let node = declaration.syntax().ok_or(EXPECTED_RECORD)?;
                if ast::child::<ast::LetPattern>(&node)
                    .is_some_and(|pattern| pattern.binder().is_none())
                {
                    return Err(EXPECTED_RECORD);
                }
                let uri = declaration.index().uri();
                if let Some(ty) = ast::child::<ast::TypeExpr>(&node) {
                    return self.type_fields(uri, ty, depth + 1).ok_or(EXPECTED_RECORD);
                }
                if matches!(
                    node.kind(),
                    K::ConstDecl | K::PureAlias | K::Let | K::State | K::Computed
                ) {
                    return self.argument_fields(uri, ast::child(&node), depth + 1);
                }
                Err(EXPECTED_RECORD)
            }
            _ => Err(EXPECTED_RECORD),
        }
    }

    fn type_fields(&self, uri: &str, ty: ast::TypeExpr, depth: usize) -> Option<Vec<String>> {
        if depth == MAX_ALIAS_DEPTH || ty.is_nullable() {
            return None;
        }
        if let Some(group) = ty.grouping() {
            return self.type_fields(uri, group.inner()?, depth + 1);
        }
        let declaration = self.resolve(uri, &ty.name()?, ReferenceKind::Type)?;
        let node = declaration.syntax()?;
        if let Some(record) = ast::Struct::cast(node.clone()) {
            return record
                .fields()
                .map(|field| field.key().map(field_name))
                .collect();
        }
        let alias = ast::TypeAlias::cast(node)?;
        self.type_fields(declaration.index().uri(), alias.type_expr()?, depth + 1)
    }
}

fn ungroup(mut expr: ast::Expr) -> Option<ast::Expr> {
    while let ast::Expr::Group(group) = expr {
        expr = group.expression()?;
    }
    Some(expr)
}

fn field_name(key: ast::SurfaceKey) -> String {
    key.syntax().text().trim().to_owned()
}
