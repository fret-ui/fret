//! Connect private document declarations to the verified ROM without changing the App image.

use std::collections::{BTreeMap, BTreeSet};

use fret_compiler::{CompileOptions, MemoryPackageFs, PackageFs};
use fret_loader::MountProfile;
use smol_str::SmolStr;

use fret_syntax::{
    SyntaxKind,
    ast::{self, AstNode},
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
        let source = fs
            .read_utf8(path)
            .ok_or_else(|| source_error("missing module source"))?;
        let module = ast::Module::cast(fret_syntax::parse(&source).root())
            .ok_or_else(|| source_error("missing module declaration"))?;
        for item in module.items() {
            let node = item.syntax();
            if matches!(node.kind(), SyntaxKind::State | SyntaxKind::Computed)
                && let Some(name) =
                    ast::child::<ast::Name>(node).and_then(|name| name.segments().next())
            {
                origins
                    .entry(SmolStr::new(name.text()))
                    .or_default()
                    .push(path);
            }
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
