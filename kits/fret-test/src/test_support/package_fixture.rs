//! Compile small authored fixtures against a caller-supplied package registry.

use std::{collections::BTreeSet, fmt::Write, path::Path, sync::Arc};

use fret_core::NodeId;
use fret_data::{
    UiBlueprint,
    asset::{AssetBytes, AssetProvider, AssetStatus},
    patch::{CompiledModule, CustomTagSpec},
};
use fret_tooling::{
    ByteSpan, DocumentIndex,
    project::{EmbeddedPackages, package_import},
    semantic::SymbolKind,
};

use crate::{
    FretTester, TestError,
    matrix::{MemoryFixtureAssets, StepError},
};

mod cache;

const FIXTURE_MANIFEST: &str = r#"
[package]
name = "fixture"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"#;

fn scan_quoted_package_imports<'a>(source: &'a str, out: &mut Vec<&'a str>) {
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'"' {
            let start = i + 1;
            i = start;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == b'"' {
                    if let Some(slice) = source.get(start..i)
                        && slice.starts_with('@')
                    {
                        out.push(slice);
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }
}

fn fixture_manifest<'a>(
    packages: &EmbeddedPackages,
    sources: impl Iterator<Item = &'a str>,
) -> String {
    let mut dependencies = BTreeSet::new();
    let mut quoted = Vec::new();
    for source in sources {
        quoted.clear();
        scan_quoted_package_imports(source, &mut quoted);
        for path in &quoted {
            if let Some((id, _)) = package_import(path)
                && packages
                    .uri(&Path::new("registry").join(id).join("fret.toml"))
                    .is_some()
            {
                dependencies.insert(id);
            }
        }
    }
    let mut manifest = FIXTURE_MANIFEST.to_owned();
    for id in dependencies {
        writeln!(manifest, r#""{id}" = {{ path = "../registry/{id}" }}"#).unwrap();
    }
    manifest
}

/// Loads an authored fixture and its local files against embedded packages under `registry`.
pub fn load_fixture(
    packages: &EmbeddedPackages,
    source: &str,
    files: &[(&str, &str)],
) -> Result<UiBlueprint, StepError> {
    with_files(packages, source, files, |files| {
        MemoryFixtureAssets::new(files)
            .with_packages(packages)
            .load("src/main.fret")
    })
}

fn has_module_state_or_computed(files: &[(&str, &str)]) -> bool {
    files.iter().any(|(path, source)| {
        if !path.ends_with(".fret") || path.starts_with('@') {
            return false;
        }
        let module_scope = ByteSpan {
            start: 0,
            end: source.len(),
        };
        DocumentIndex::new(*path, source).symbols().iter().any(|s| {
            matches!(s.kind(), SymbolKind::State | SymbolKind::Computed)
                && s.scope() == module_scope
        })
    })
}

/// Compile an executable fixture with the default package policy. Source inspection,
/// lint overrides, rejection tests and reloads must use [load_fixture] instead.
pub fn compile_fixture(
    packages: &EmbeddedPackages,
    source: &str,
    files: &[(&str, &str)],
    tags: &[CustomTagSpec],
) -> Result<Arc<CompiledModule>, StepError> {
    with_files(packages, source, files, |files| {
        let cache_path = cache::cache_path(packages, files, tags);
        if let Some(hit) = cache_path.as_deref().and_then(cache::ram_get) {
            return Ok(hit);
        }
        // Binary `.fretb` disk reloads strip source-module provenance needed by
        // `MountedBundle::state_path(None, ...)` for module-level state/computed items.
        // Keep those fixtures on the source-backed RAM cache instead of degrading on disk hit.
        let disk_cache = !has_module_state_or_computed(files);
        let entry = disk_cache
            .then(|| cache_path.clone().and_then(cache::Entry::open))
            .flatten();
        if let Some(module) = entry.as_ref().and_then(|entry| entry.read(tags)) {
            return Ok(module);
        }
        let (blueprint, clean) =
            MemoryFixtureAssets::new(files).load_project(packages, "src/main.fret", &[])?;
        let module = blueprint.clone().compile(tags).map_err(TestError::from)?;
        if clean {
            if let Some(entry) = entry {
                entry.publish(&blueprint, &module);
            }
            if let Some(path) = cache_path {
                cache::ram_put(path, Arc::clone(&module));
            }
        }
        Ok(module)
    })
}

/// Compile an immutable embedded package entry (such as an official `@fret_ui/stories` entry)
/// with the shared content-addressed RAM + disk `.fretb` cache.
pub fn compile_entry(
    packages: &EmbeddedPackages,
    uri: &fret_data::asset::AssetUri,
    tags: &[CustomTagSpec],
) -> Result<Arc<CompiledModule>, StepError> {
    let cache_path = cache::entry_cache_path(packages, uri.as_str(), tags);
    if let Some(hit) = cache_path.as_deref().and_then(cache::ram_get) {
        return Ok(hit);
    }
    let entry = cache_path.and_then(cache::Entry::open);
    if let Some(module) = entry.as_ref().and_then(|entry| entry.read(tags)) {
        return Ok(module);
    }
    let project = packages
        .compile_entry(uri, |_| None)
        .map_err(StepError::contract)?
        .ok_or_else(|| StepError::contract(format!("missing embedded entry {uri}")))?;
    let clean = project.diagnostics.is_empty();
    let blueprint = project
        .blueprint()
        .map_err(|error| StepError::contract(error.to_string()))?
        .ok_or_else(|| StepError::contract(format!("load {uri}: {:?}", project.diagnostics)))?;
    let Some(entry) = entry.filter(|_| clean) else {
        return Ok(blueprint.compile(tags).map_err(TestError::from)?);
    };
    let module = blueprint.clone().compile(tags).map_err(TestError::from)?;
    entry.publish(&blueprint, &module);
    cache::ram_put(entry.path().to_owned(), Arc::clone(&module));
    Ok(module)
}

fn with_files<T>(
    packages: &EmbeddedPackages,
    source: &str,
    files: &[(&str, &str)],
    run: impl FnOnce(&[(&str, &str)]) -> T,
) -> T {
    // The package linker loads every export of each dependency. Use the direct
    // imports of the authored fixture and let the actual manifests supply transitive dependencies.
    let local_sources = files.iter().filter_map(|(path, source)| {
        (path.ends_with(".fret") && !path.starts_with('@')).then_some(*source)
    });
    let manifest = fixture_manifest(packages, std::iter::once(source).chain(local_sources));
    let files = [("fret.toml", manifest.as_str()), ("src/main.fret", source)]
        .into_iter()
        .chain(files.iter().copied())
        .collect::<Vec<_>>();
    run(&files)
}

/// Finds the single live node exported as `name`.
#[track_caller]
pub fn part(ui: &FretTester, name: &str) -> NodeId {
    let mut matches = parts(ui, name);
    let node = matches
        .next()
        .unwrap_or_else(|| panic!("missing part {name}"));
    assert!(matches.next().is_none(), "multiple parts named {name}");
    node
}

/// Visits the live nodes exported as `name`.
pub fn parts<'a>(ui: &'a FretTester, name: &'a str) -> impl Iterator<Item = NodeId> + 'a {
    let mount = ui.mounted().unwrap();
    mount
        .live_nodes()
        .filter(move |&node| mount.part(node) == Some(name))
}

/// Reads a fixture source that the asset provider exposes as static bytes.
#[track_caller]
pub fn static_source(provider: &mut dyn AssetProvider, uri: &str) -> &'static str {
    let AssetStatus::Ready {
        bytes: AssetBytes::Static(bytes),
        ..
    } = provider.fetch(uri)
    else {
        panic!("missing embedded source {uri}");
    };
    std::str::from_utf8(bytes).unwrap()
}
