#![allow(
    dead_code,
    reason = "Shared by integration test binaries with different entry points"
)]

use std::{
    collections::BTreeSet,
    fmt::Write,
    path::Path,
    sync::{Arc, OnceLock},
};

use fret_core::NodeId;
use fret_data::{
    DataStore, UiBlueprint,
    asset::{AssetBytes, AssetProvider, AssetStatus, AssetUri},
    patch::{CompiledModule, CustomTagSpec},
};
use fret_test::{
    FretTester,
    matrix::{MemoryFixtureAssets, StepError},
};
use fret_tooling::project::{EmbeddedPackages, ProjectCompilation, package_import};
use fret_ui_assets::BuiltinAssetProvider;

pub const APP_MANIFEST: &str = r#"
[package]
name = "fixture"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/app" = { path = "../registry/@fret_ui/app" }
"@fret_ui/game" = { path = "../registry/@fret_ui/game" }
"@fret_ui/hud_recipes" = { path = "../registry/@fret_ui/hud_recipes" }
"@fret_ui/icons" = { path = "../registry/@fret_ui/icons" }
"@fret_ui/stories" = { path = "../registry/@fret_ui/stories" }
"@fret_ui/studio" = { path = "../registry/@fret_ui/studio" }
"#;

pub fn packages() -> &'static EmbeddedPackages {
    static PACKAGES: OnceLock<EmbeddedPackages> = OnceLock::new();
    PACKAGES.get_or_init(|| {
        let mut provider = BuiltinAssetProvider::new();
        let paths = provider
            .manifest()
            .packages
            .iter()
            .flat_map(|package| &package.assets)
            .map(|entry| entry.uri.as_str());
        EmbeddedPackages::new(Path::new("registry"), &mut provider, paths).unwrap()
    })
}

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

fn fixture_manifest<'a>(sources: impl Iterator<Item = &'a str>) -> String {
    let provider = BuiltinAssetProvider::new();
    let mut dependencies = BTreeSet::new();
    let mut quoted = Vec::new();
    for source in sources {
        quoted.clear();
        scan_quoted_package_imports(source, &mut quoted);
        for path in &quoted {
            if let Some((id, _)) = package_import(path)
                && let Some(package) = provider
                    .manifest()
                    .packages
                    .iter()
                    .find(|package| package.package_id == id)
            {
                dependencies.insert(&package.package_id);
            }
        }
    }
    let mut manifest = FIXTURE_MANIFEST.to_owned();
    for id in dependencies {
        writeln!(manifest, r#""{id}" = {{ path = "../registry/{id}" }}"#).unwrap();
    }
    manifest
}

#[track_caller]
pub fn fixture(source: &str) -> UiBlueprint {
    fixture_with_files(source, &[])
}

#[track_caller]
pub fn fixture_with_files(source: &str, files: &[(&str, &str)]) -> UiBlueprint {
    load_fixture(source, files).unwrap()
}

pub fn load_fixture(source: &str, files: &[(&str, &str)]) -> Result<UiBlueprint, StepError> {
    // The package linker loads every export of each dependency. Use the direct
    // imports of the authored fixture and let the actual manifests supply transitive dependencies.
    let local_sources = files.iter().filter_map(|(path, source)| {
        (path.ends_with(".fret") && !path.starts_with('@')).then_some(*source)
    });
    let manifest = fixture_manifest(std::iter::once(source).chain(local_sources));
    let files = [("fret.toml", manifest.as_str()), ("src/main.fret", source)]
        .into_iter()
        .chain(files.iter().copied())
        .collect::<Vec<_>>();
    MemoryFixtureAssets::new(&files)
        .with_packages(packages())
        .load("src/main.fret")
}

/// Compile immutable fixtures once when a replay needs several fresh mounts.
#[track_caller]
pub fn compile(source: &str, tags: &[CustomTagSpec]) -> Arc<CompiledModule> {
    fixture(source).compile(tags).unwrap()
}

pub fn standard_tags() -> &'static [CustomTagSpec] {
    static TAGS: OnceLock<Vec<CustomTagSpec>> = OnceLock::new();
    TAGS.get_or_init(fret_tooling::standard_tags)
}

#[track_caller]
pub fn mount(
    source: &str,
    entry: &str,
    size: (f32, f32),
    tags: &[CustomTagSpec],
    store: DataStore,
) -> FretTester {
    FretTester::mount_with_store(fixture(source), entry, size, tags, store).unwrap()
}

#[track_caller]
pub fn part(ui: &FretTester, name: &str) -> NodeId {
    let mut matches = parts(ui, name);
    let node = matches
        .next()
        .unwrap_or_else(|| panic!("missing part {name}"));
    assert!(matches.next().is_none(), "multiple parts named {name}");
    node
}

pub fn parts<'a>(ui: &'a FretTester, name: &'a str) -> impl Iterator<Item = NodeId> + 'a {
    let mount = ui.mounted().unwrap();
    mount
        .live_nodes()
        .filter(move |&node| mount.part(node) == Some(name))
}

#[track_caller]
pub fn source(uri: &str) -> &'static str {
    let AssetStatus::Ready {
        bytes: AssetBytes::Static(bytes),
        ..
    } = BuiltinAssetProvider::new().fetch(uri)
    else {
        panic!("missing embedded source {uri}");
    };
    std::str::from_utf8(bytes).unwrap()
}

pub fn project(uri: &str, overlay: impl Fn(&AssetUri) -> Option<Vec<u8>>) -> ProjectCompilation {
    let provider = BuiltinAssetProvider::new();
    let uri = provider.package_roots().resolve(uri).unwrap();
    packages()
        .compile_entry(&uri, overlay)
        .unwrap()
        .unwrap_or_else(|| panic!("missing {uri}"))
}

#[track_caller]
pub fn load(uri: &str) -> UiBlueprint {
    blueprint(&project(uri, |_| None))
}

pub fn blueprint(project: &ProjectCompilation) -> UiBlueprint {
    project
        .blueprint()
        .unwrap()
        .unwrap_or_else(|| panic!("{:?}", project.diagnostics))
}
