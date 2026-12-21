mod catalog;
mod extract;

use std::{
    collections::BTreeSet,
    ffi::OsString,
    path::{Path, PathBuf},
};

use fret_cli::dtcg::source::{load_modules_with_manifest, location};
use fret_tooling::syntax::{
    ast::{self, AstNode},
    decode_string_literal,
};

use self::catalog::{Catalog, PatternKey};
use super::{CliResult, files::Sources, source_option};

pub(super) const USAGE: &str = "Usage: fret l10n <source.fret|dir> <catalog.ftl|dir>... \
[--root <dir>] [--package @org/pkg=<dir>]... [--builtin]\n       \
fret l10n extract <source.fret|dir> [--format json|ftl] [--out <path>] [--no-deps] \
[--root <dir>] [--package @org/pkg=<dir>]... [--builtin]";

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Call {
    location: String,
    key: PatternKey,
    parameters: BTreeSet<String>,
    args: BTreeSet<String>,
    inline: BTreeSet<String>,
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> CliResult<bool> {
    let first = args.next();
    if first.as_deref().and_then(|arg| arg.to_str()) == Some("extract") {
        return extract::run(args);
    }
    let mut args = first.into_iter().chain(args);
    let mut input = None;
    let mut sources = Sources::default();
    let mut catalogs = Vec::new();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return Ok(true);
            }
            Some("--root" | "--package" | "--builtin") => {
                source_option(&mut sources, &arg, &mut args)?;
            }
            Some(flag) if flag.starts_with('-') => {
                return Err(format!("unknown option {flag:?}").into());
            }
            _ if input.is_none() => input = Some(PathBuf::from(arg)),
            _ => catalogs.push(PathBuf::from(arg)),
        }
    }
    let input = input.ok_or(USAGE)?;
    if catalogs.is_empty() {
        return Err(USAGE.into());
    }

    let calls = load_calls(&input, &sources)?;
    let mut errors = Vec::new();
    for path in catalogs {
        let result = if path.is_file()
            && std::fs::read_to_string(&path)?.starts_with(extract::DEPENDENCY_TEMPLATE_HEADER)
        {
            let calls = load_calls_with_dependencies(&input, &sources, true)?;
            check_catalog(&path, &calls, &mut errors)
        } else {
            check_catalog(&path, &calls, &mut errors)
        };
        if let Err(error) = result {
            errors.push(error.to_string());
        }
    }
    for error in &errors {
        eprintln!("error: {error}");
    }
    Ok(errors.is_empty())
}

fn load_calls(input: &Path, sources: &Sources) -> CliResult<BTreeSet<Call>> {
    load_calls_with_dependencies(input, sources, false)
}

fn load_calls_with_dependencies(
    input: &Path,
    sources: &Sources,
    include_deps: bool,
) -> CliResult<BTreeSet<Call>> {
    let (mut files, path) = sources.resolve(input)?;
    let (uris, _) = files.project_uris(&path)?;
    let root_package = uris
        .first()
        .and_then(|uri| uri.package_id())
        .map(str::to_owned);
    let mut provider = files.provider()?;
    let mut calls = BTreeSet::new();
    let modules = load_modules_with_manifest(&mut *provider, uris, |id, source| {
        files.package_manifest(id, source)
    })?;
    for (uri, module) in modules {
        if !include_deps && uri.package_id() != root_package.as_deref() {
            continue;
        }
        for call in module
            .syntax
            .syntax()
            .descendants()
            .filter_map(ast::CallExpr::cast)
        {
            let Some(name) = call.name() else { continue };
            let mut segments = name.segments();
            let Some(name) = segments.next() else {
                continue;
            };
            if name.text() == "t" && segments.next().is_none() {
                let location = location(
                    uri.as_str(),
                    module.syntax.syntax().text(),
                    name.range().start,
                );
                calls.insert(read_call(&call, location)?);
            }
        }
    }
    Ok(calls)
}

fn read_call(call: &ast::CallExpr, location: String) -> CliResult<Call> {
    let mut args = call.arguments();
    let key = args
        .next()
        .and_then(|arg| match arg.value()? {
            ast::Expr::Literal(literal) => decode_string_literal(literal.value()?.text()),
            _ => None,
        })
        .filter(|key| !key.is_empty())
        .ok_or_else(|| format!("{location}: expected a literal localization key"))?;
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
            return Err(
                format!("{location}: expected one `args` and one `inline` record at most").into(),
            );
        }
        let Some(ast::Expr::Record(record)) = arg.value() else {
            return Err(format!("{location}: expected a localization argument record").into());
        };
        let target = if name == Some("inline") {
            &mut inline_names
        } else {
            &mut argument_names
        };
        for item in record.items() {
            let ast::RecordEntry::Field(field) = item else {
                return Err(format!("{location}: expected explicit localization fields").into());
            };
            if let Some(name) = field.key().and_then(|key| key.identifier()) {
                target.insert(name.text().to_owned());
            }
            if let Some(name) = field.key().and_then(|key| key.identifier())
                && !parameters.insert(name.text().to_owned())
            {
                return Err(
                    format!("{location}: duplicate localization field `{}`", name.text()).into(),
                );
            }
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

fn check_catalog(path: &Path, calls: &BTreeSet<Call>, errors: &mut Vec<String>) -> CliResult<()> {
    let catalog = Catalog::read(path)?;
    let mut used = BTreeSet::new();
    for call in calls {
        let Some(expected) = catalog.parameters(&call.key, &mut used) else {
            errors.push(format!(
                "{}: missing key `{}` in {}",
                call.location,
                call.key,
                path.display()
            ));
            continue;
        };
        let mut mismatch = Vec::new();
        for name in expected
            .iter()
            .filter(|name| !call.parameters.contains(**name))
        {
            mismatch.push(format!("missing ${name}"));
        }
        for name in call
            .parameters
            .iter()
            .filter(|name| !expected.contains(name.as_str()))
        {
            mismatch.push(format!("unexpected ${name}"));
        }
        if !mismatch.is_empty() {
            errors.push(format!(
                "{}: parameter mismatch for `{}` in {} ({})",
                call.location,
                call.key,
                path.display(),
                mismatch.join(", ")
            ));
        }
    }
    for (key, location) in catalog.unused(&used) {
        errors.push(format!("{location}: unused key `{key}`"));
    }
    for (location, key) in catalog.missing_references(&used) {
        errors.push(format!("{location}: missing Fluent reference `{key}`"));
    }
    catalog.check_reference_cycles(&used, errors);
    Ok(())
}
