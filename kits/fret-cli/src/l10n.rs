mod calls;
mod catalog;
mod extract;

use std::{
    collections::BTreeSet,
    ffi::OsString,
    path::{Path, PathBuf},
};

use fret_cli::dtcg::source::load_modules_with_manifest;

use self::{
    calls::{Call, Calls, source_entries},
    catalog::Catalog,
};
use super::{CliResult, files::Sources, source_option};

pub(super) const USAGE: &str = "Usage: fret l10n <source.fret|dir> <catalog.ftl|dir>... \
[--root <dir>] [--package @org/pkg=<dir>]... [--builtin]\n       \
fret l10n extract <source.fret|dir> [--format json|ftl] [--out <path>] [--no-deps] \
[--root <dir>] [--package @org/pkg=<dir>]... [--builtin]";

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
    let (uris, root) = source_entries(&mut files, &path)?;
    let mut provider = files.provider()?;
    let modules = load_modules_with_manifest(&mut *provider, uris, |id, source| {
        files.package_manifest(id, source)
    })?;
    let reader = Calls::new(&modules);
    let mut calls = BTreeSet::new();
    for uri in modules.keys() {
        if !include_deps && uri.package_id() != root.package_id() {
            continue;
        }
        for call in reader.in_module(uri) {
            calls.insert(call?);
        }
    }
    Ok(calls)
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
