//! Connect private document declarations to the verified ROM without changing the App image.

use std::collections::{BTreeMap, BTreeSet};

use fret_compiler::{CompileOptions, MemoryPackageFs, PackageFs, SourceModuleLink};
use fret_loader::MountProfile;
use smol_str::SmolStr;

use fret_syntax::{
    SyntaxKind, SyntaxNode, SyntaxToken,
    ast::{self, AstNode},
    decode_string_literal,
};

use crate::{BlueprintError, runtime::FretBundle};

pub(crate) fn collect<'a>(
    fs: &MemoryPackageFs,
    root: &str,
    bytes: &[u8],
    files: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeMap<u16, SmolStr>, BlueprintError> {
    let mut origins = BTreeMap::<_, Vec<_>>::new();
    for path in files {
        let module = read_module(fs, path)?;
        for name in module.items().filter_map(|item| global_name(item.syntax())) {
            origins
                .entry(SmolStr::new(name.text()))
                .or_default()
                .push(path);
        }
    }
    if origins.is_empty() {
        return Ok(BTreeMap::new());
    }
    let bundle = FretBundle::from_fretb(bytes, &MountProfile::default()).map_err(source_error)?;
    let globals = bundle.source_global_names().map_err(source_error)?;
    let ambiguous = globals
        .iter()
        .any(|(_, name)| origins.get(*name).is_some_and(|files| files.len() > 1));
    let scoped = if ambiguous {
        scope_markers(fs, root, &globals, &origins)?
    } else {
        BTreeMap::new()
    };
    Ok(globals
        .into_iter()
        .filter_map(|(owner, name)| {
            let files = origins.get(name)?;
            let file = match files.as_slice() {
                [file] => *file,
                _ => *scoped.get(&owner)?,
            };
            Some((owner, SmolStr::new(file)))
        })
        .collect())
}

pub(crate) fn collect_linked<'a>(
    fs: &MemoryPackageFs,
    roots: impl IntoIterator<Item = &'a str>,
    bundle: &FretBundle,
    links: &'a BTreeMap<String, SourceModuleLink>,
) -> Result<BTreeMap<u16, SmolStr>, BlueprintError> {
    let globals = bundle.source_global_names().map_err(source_error)?;
    if globals.is_empty() {
        return Ok(BTreeMap::new());
    }

    // App owners are assigned with imported modules before their importers. A
    // forward reference can move a declaration within its module. Each module
    // declares a given name once, so only compare the owner order per name.
    let mut origins = BTreeMap::<SmolStr, Vec<&str>>::new();
    let mut seen = BTreeSet::new();
    let mut pending: Vec<(&str, Option<ast::Module>)> =
        roots.into_iter().map(|path| (path, None)).collect();
    pending.reverse();
    while let Some((path, module)) = pending.pop() {
        if let Some(module) = module {
            for name in module.items().filter_map(|item| global_name(item.syntax())) {
                origins
                    .entry(SmolStr::new(name.text()))
                    .or_default()
                    .push(path);
            }
        } else if seen.insert(path) {
            let module = read_module(fs, path)?;
            let link = links
                .get(path)
                .ok_or_else(|| source_error("missing compiled module link"))?;
            let imports: Vec<_> = module
                .items()
                .filter_map(|item| {
                    let node = item.syntax();
                    let token = match node.kind() {
                        SyntaxKind::Import => ast::Import::cast(node.clone())?.source()?,
                        SyntaxKind::Reexport => ast::Reexport::cast(node.clone())?.source()?,
                        _ => return None,
                    };
                    decode_string_literal(token.text())
                })
                .map(|import| {
                    link.imports
                        .get(&import)
                        .map(String::as_str)
                        .ok_or_else(|| source_error("missing compiled import link"))
                })
                .collect::<Result<_, _>>()?;
            pending.push((path, Some(module)));
            pending.extend(imports.into_iter().rev().map(|path| (path, None)));
        }
    }

    let mut owners = BTreeMap::<_, Vec<_>>::new();
    for (owner, name) in globals {
        owners.entry(name).or_default().push(owner);
    }
    let mut sources = BTreeMap::new();
    for (name, owners) in owners {
        let files = origins
            .get(name)
            .filter(|files| files.len() == owners.len())
            .ok_or_else(|| {
                source_error(format!(
                    "compiled global `{name}` does not match its source declarations"
                ))
            })?;
        sources.extend(owners.into_iter().zip(files.iter().map(SmolStr::new)));
    }
    Ok(sources)
}

fn read_module(fs: &MemoryPackageFs, path: &str) -> Result<ast::Module, BlueprintError> {
    let source = fs
        .read_utf8(path)
        .ok_or_else(|| source_error("missing module source"))?;
    ast::Module::cast(fret_syntax::parse(&source).root())
        .ok_or_else(|| source_error("missing module declaration"))
}

fn global_name(node: &SyntaxNode) -> Option<SyntaxToken> {
    if matches!(node.kind(), SyntaxKind::State | SyntaxKind::Computed) {
        ast::child::<ast::Name>(node)?.segments().next()
    } else {
        None
    }
}

fn scope_markers<'a>(
    fs: &MemoryPackageFs,
    root: &str,
    globals: &[(u16, &str)],
    origins: &BTreeMap<SmolStr, Vec<&'a str>>,
) -> Result<BTreeMap<u16, &'a str>, BlueprintError> {
    // Private globals from a module are admitted before its final declaration.
    // Compile a source-only copy with one marker per declaring module, then
    // match global owners in emission order. The mounted binary stays unchanged.
    let mut probe = fs.clone();
    let mut markers = BTreeMap::new();
    for (index, path) in origins
        .values()
        .flatten()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .enumerate()
    {
        let mut source = fs
            .read_utf8(path)
            .ok_or_else(|| source_error("missing module source"))?;
        let mut marker = format!("fret_scope_marker_{index}");
        while source.contains(&marker)
            || origins.contains_key(marker.as_str())
            || markers.contains_key(&marker)
        {
            marker.push('_');
        }
        use std::fmt::Write;
        writeln!(source, "\ncomputed {marker}: Bool = false").expect("writing to String");
        probe.insert_text(path, source);
        markers.insert(marker, path);
    }
    let probe = FretBundle::compile_package(&probe, root, None, &CompileOptions::default())
        .map_err(source_error)?;
    let mut expected = globals.iter();
    let mut pending = Vec::new();
    let mut scoped = BTreeMap::new();
    for (_, name) in probe.source_global_names().map_err(source_error)? {
        if let Some(&file) = markers.get(name) {
            for (owner, name) in pending.drain(..) {
                if !origins.get(name).is_some_and(|files| files.contains(&file)) {
                    return Err(source_error(
                        "global declaration does not belong to its module",
                    ));
                }
                scoped.insert(owner, file);
            }
        } else {
            let Some(&(owner, _)) = expected.next().filter(|(_, original)| *original == name)
            else {
                return Err(source_error(
                    "global declaration order changed while resolving module scope",
                ));
            };
            pending.push((owner, name));
        }
    }
    if !pending.is_empty() || expected.next().is_some() {
        return Err(source_error("global declaration has no module scope"));
    }
    Ok(scoped)
}

fn source_error(error: impl std::fmt::Display) -> BlueprintError {
    BlueprintError::new(Default::default(), error.to_string())
}
