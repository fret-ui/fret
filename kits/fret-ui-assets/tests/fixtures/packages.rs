use std::{
    path::Path,
    sync::{Arc, OnceLock},
};

use fret_data::{
    DataStore, UiBlueprint,
    asset::{AssetProvider, AssetUri},
    patch::{CompiledModule, CustomTagSpec},
};
use fret_test::{FretTester, matrix::StepError, test_support::package_fixture};
use fret_tooling::project::{EmbeddedPackages, ProjectCompilation};
use fret_ui_assets::BuiltinAssetProvider;

pub use package_fixture::{part, parts};

/// Find behavior endpoints independently of skin export names.
pub fn endpoints<'a>(
    ui: &'a FretTester,
    name: &'a str,
) -> impl Iterator<Item = fret_core::NodeId> + 'a {
    let mount = ui.mounted().unwrap();
    mount
        .live_nodes()
        .filter(move |&node| mount.controller_part(node) == Some(name))
}

#[track_caller]
pub fn endpoint(ui: &FretTester, name: &str) -> fret_core::NodeId {
    let mut nodes = endpoints(ui, name);
    let node = nodes
        .next()
        .unwrap_or_else(|| panic!("missing endpoint {name}"));
    assert!(nodes.next().is_none(), "multiple endpoints named {name}");
    node
}

/// One shared index and compilation session per test binary, including parallel scans.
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

#[track_caller]
pub fn fixture(source: &str) -> UiBlueprint {
    fixture_with_files(source, &[])
}

#[track_caller]
pub fn fixture_with_files(source: &str, files: &[(&str, &str)]) -> UiBlueprint {
    load_fixture(source, files).unwrap()
}

pub fn load_fixture(source: &str, files: &[(&str, &str)]) -> Result<UiBlueprint, StepError> {
    package_fixture::load_fixture(packages(), source, files)
}

/// Compile immutable fixtures once when a replay needs several fresh mounts.
#[track_caller]
pub fn compile(source: &str, tags: &[CustomTagSpec]) -> Arc<CompiledModule> {
    package_fixture::compile_fixture(packages(), source, &[], tags).unwrap()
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
    FretTester::mount_compiled(
        compile(source, tags),
        entry,
        size,
        store,
        Default::default(),
    )
    .unwrap()
}

#[track_caller]
pub fn source(uri: &str) -> &'static str {
    package_fixture::static_source(&mut BuiltinAssetProvider::new(), uri)
}

pub fn project(uri: &str, overlay: impl Fn(&AssetUri) -> Option<Vec<u8>>) -> ProjectCompilation {
    project_in(packages(), uri, overlay)
}

/// Allow isolation tests to run the same fixture in independent compiler sessions.
pub fn project_in(
    packages: &EmbeddedPackages,
    uri: &str,
    overlay: impl Fn(&AssetUri) -> Option<Vec<u8>>,
) -> ProjectCompilation {
    let provider = BuiltinAssetProvider::new();
    let uri = provider.package_roots().resolve(uri).unwrap();
    packages
        .compile_entry(&uri, overlay)
        .unwrap()
        .unwrap_or_else(|| panic!("missing {uri}"))
}

#[track_caller]
pub fn load(uri: &str) -> UiBlueprint {
    blueprint(&project(uri, |_| None))
}

#[track_caller]
pub fn compile_entry(uri: &str, tags: &[CustomTagSpec]) -> Arc<CompiledModule> {
    let provider = BuiltinAssetProvider::new();
    let uri = provider.package_roots().resolve(uri).unwrap();
    package_fixture::compile_entry(packages(), &uri, tags).unwrap()
}

pub fn blueprint(project: &ProjectCompilation) -> UiBlueprint {
    project
        .blueprint()
        .unwrap()
        .unwrap_or_else(|| panic!("{:?}", project.diagnostics))
}

/// A composite Field has a value owner and exactly one native input.
#[track_caller]
pub fn field_editor(ui: &FretTester) -> fret_core::NodeId {
    let inputs = endpoints(ui, "input").collect::<Vec<_>>();
    assert_eq!(inputs.len(), 2);
    let mut editors = inputs.into_iter().filter(|&id| {
        ui.tree
            .text_edit(id)
            .is_some_and(|edit| edit.config().is_some())
    });
    let editor = editors.next().unwrap();
    assert!(editors.next().is_none());
    editor
}
