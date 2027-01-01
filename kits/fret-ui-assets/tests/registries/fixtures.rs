use std::{collections::BTreeMap, sync::Arc};

use fret_core::{NodeId, UiAction};
use fret_data::{
    DataStore, UiBlueprint, UiValue,
    asset::{AssetBytes, AssetProvider, AssetStatus, PackageRoots},
    patch::CustomTagSpec,
};
use fret_grid::DATA_GRID_TAG;
use fret_table::DATA_TABLE_TAG;
use fret_test::{Finder, FretTester};

use crate::{
    craft_harness::{APP_FONTS, mount_tracked, only, register_fonts},
    package_fixtures,
};

pub(super) fn tags() -> Vec<CustomTagSpec> {
    fret_base::CONTROL_TAGS
        .iter()
        .copied()
        .chain(fret_datetime::mount::DATETIME_TAGS.iter().copied())
        .chain([
            DATA_TABLE_TAG,
            DATA_GRID_TAG,
            fret_inspector::ModelInspectorParts::TAG_SPEC,
            fret_inspector::color::ColorPickerParts::tag("hdr_color_picker"),
            fret_inspector::asset::ASSET_PICKER_TAG,
        ])
        .chain(fret_devtools::DevToolsParts::TAGS.iter().copied())
        .chain(fret_game::mount::GAME_TAGS.iter().copied())
        .chain([fret_graph::GRAPH_CANVAS_TAG])
        .chain(fret_timeline::TIMELINE_TAGS.iter().copied())
        .collect()
}

#[track_caller]
pub(super) fn mount_registry_fixture(
    registry: &'static str,
    entry: &str,
    source: String,
    size: (f32, f32),
    store: DataStore,
) -> FretTester {
    mount_registry_blueprint(
        registry,
        entry,
        package_fixtures::fixture(&source),
        size,
        store,
    )
}

#[track_caller]
pub(super) fn mount_registry_blueprint(
    registry: &str,
    entry: &str,
    blueprint: UiBlueprint,
    size: (f32, f32),
    store: DataStore,
) -> FretTester {
    let mut tester = mount_tracked(blueprint, entry, size, &tags(), store);
    if registry == "app" {
        register_fonts(&mut tester, APP_FONTS);
    }
    tester
}

pub(super) fn text(value: &str) -> UiValue {
    UiValue::Str(Arc::from(value))
}

pub(super) fn set_list(
    store: &mut DataStore,
    name: &str,
    items: impl IntoIterator<Item = UiValue>,
) {
    let path = store.path(name);
    let _ = store.set(path, UiValue::List(items.into_iter().collect()));
}

pub(super) struct RegistryFixture {
    pub(super) assets: BTreeMap<String, (Arc<[u8]>, u64)>,
    pub(super) kind: &'static str,
    builtin: fret_ui_assets::BuiltinAssetProvider,
}

impl RegistryFixture {
    pub(super) fn read(kind: &'static str) -> Self {
        let mut builtin = fret_ui_assets::BuiltinAssetProvider::new();
        let id = format!("@fret_ui/{kind}");
        let prefix = format!("{id}/src/");
        let package = builtin
            .manifest()
            .packages()
            .iter()
            .find(|package| package.package_id() == id)
            .unwrap();
        let assets = package
            .assets()
            .iter()
            .filter_map(|entry| {
                let local = entry.uri().strip_prefix(&prefix)?;
                let AssetStatus::Ready { bytes, rev } = builtin.fetch(entry.uri()) else {
                    panic!("missing {}", entry.uri());
                };
                Some((local.to_owned(), (Arc::from(bytes.as_ref()), rev)))
            })
            .collect();
        Self {
            assets,
            kind,
            builtin,
        }
    }

    pub(super) fn relative<'a>(&self, uri: &'a str) -> Option<&'a str> {
        if let Some((_, package)) = uri.rsplit_once("@fret_ui/") {
            package.strip_prefix(self.kind)?.strip_prefix("/src/")
        } else {
            Some(uri)
        }
    }

    pub(super) fn replace(&mut self, relative: &str, source: String) {
        let rev = self
            .assets
            .get(relative)
            .map_or(1, |(_, rev)| rev.wrapping_add(1));
        self.assets
            .insert(relative.into(), (source.into_bytes().into(), rev));
    }

    #[track_caller]
    pub(super) fn load(&self, name: &str) -> UiBlueprint {
        if name.starts_with('@') {
            let project = package_fixtures::project(name, |uri| {
                self.assets
                    .get(self.relative(uri.as_str())?)
                    .map(|(bytes, _)| bytes.to_vec())
            });
            return package_fixtures::blueprint(&project);
        }
        let source = std::str::from_utf8(&self.assets[name].0).unwrap();
        let imports = self
            .assets
            .iter()
            .filter(|(path, _)| path.as_str() != name)
            .map(|(path, (bytes, _))| {
                let uri = format!("@fret_ui/{}/src/{path}", self.kind);
                let key = if self.builtin.revision(&uri).is_some() {
                    uri
                } else {
                    format!("src/{path}")
                };
                (key, std::str::from_utf8(bytes).unwrap())
            })
            .collect::<Vec<_>>();
        let files = imports
            .iter()
            .map(|(uri, source)| (uri.as_str(), *source))
            .collect::<Vec<_>>();
        package_fixtures::fixture_with_files(source, &files)
    }
}

impl AssetProvider for RegistryFixture {
    fn package_roots(&self) -> &PackageRoots {
        self.builtin.package_roots()
    }

    fn fetch(&mut self, uri: &str) -> AssetStatus {
        if let Some((bytes, rev)) = self.relative(uri).and_then(|uri| self.assets.get(uri)) {
            return AssetStatus::Ready {
                bytes: AssetBytes::Shared(Arc::clone(bytes)),
                rev: *rev,
            };
        }
        self.builtin.fetch(uri)
    }

    fn revision(&self, uri: &str) -> Option<u64> {
        self.assets
            .get(self.relative(uri).unwrap_or(uri))
            .map(|(_, rev)| *rev)
            .or_else(|| self.builtin.revision(uri))
    }
}

pub(super) fn assert_trigger(tester: &FretTester, actions: &[UiAction], node: NodeId, name: &str) {
    assert!(
        matches!(actions, [UiAction::Trigger { source, action, .. }]
        if *source == node && tester.store.action_interner().resolve(*action) == Some(name)),
        "expected {name} from {node:?}, received {actions:?}"
    );
}

#[track_caller]
pub(super) fn keyed(tester: &FretTester, key: &str) -> NodeId {
    only(tester, Finder::Key(key))
}

#[track_caller]
pub(super) fn mounted_path(tester: &FretTester, name: &str) -> fret_data::PathId {
    let mount = tester.mounted().unwrap();
    if let Some(path) = mount.state_path(None, name) {
        return path;
    }
    for node in mount.live_nodes() {
        if let Some(path) = mount.state_path(Some(node), name) {
            return path;
        }
    }
    if let Some(path) = tester
        .store
        .find_path(&mount.namespace().unwrap().qualify(name))
    {
        return path;
    }
    let manifest = mount
        .module()
        .unwrap()
        .manifest("Fixture")
        .or_else(|_| mount.module().unwrap().manifest("Main"))
        .unwrap();
    let local = name.rsplit("::").next().unwrap();
    let suffix = format!("::{local}");
    manifest
        .read_paths()
        .iter()
        .chain(manifest.write_paths())
        .filter(|entry| entry.name().starts_with("@local:") && entry.name().ends_with(&suffix))
        .find_map(|entry| {
            tester
                .store
                .find_path(&mount.namespace().unwrap().qualify(entry.name()))
        })
        .unwrap_or_else(|| panic!("missing mounted path {name}"))
}

cpu_only! { include!("fixture_assertions.rs"); }
