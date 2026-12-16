use super::{BuiltinAssetProvider, PACKAGES};
use fret_data::{
    asset::PackageSourceProvider,
    patch::CustomTagSpec,
    runtime::{BundleError, FretBundle},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

#[derive(Default)]
struct Index {
    files: BTreeMap<String, &'static [u8]>,
    directories: BTreeMap<String, BTreeSet<String>>,
}

struct App<'a> {
    index: &'static Index,
    manifest: &'a str,
    source: &'a str,
}
impl PackageSourceProvider for App<'_> {
    fn list_dir(&self, path: &str) -> Option<Vec<String>> {
        match path {
            "app" => Some(vec!["fret.toml".into(), "src".into()]),
            "app/src" => Some(vec!["main.fret".into()]),
            dir => {
                let mut names: Vec<_> = self.index.directories.get(dir)?.iter().cloned().collect();
                if dir.is_empty() {
                    names.push("app".into());
                }
                Some(names)
            }
        }
    }
    fn source(&self, path: &str) -> Option<&[u8]> {
        match path {
            "app/fret.toml" => Some(self.manifest.as_bytes()),
            "app/src/main.fret" => Some(self.source.as_bytes()),
            _ => self.index.files.get(path).copied(),
        }
    }
}
impl BuiltinAssetProvider {
    /// Compile a borrowed App entry with explicit dependencies and a host tag catalog.
    /// The manifest entry is `src/main.fret`. Libraries are siblings of the App,
    /// e.g. `../fret-ui-studio`. Only the path index is built on first use.
    pub fn compile_app_with_tags(
        &self,
        manifest: &str,
        source: &str,
        tags: &[CustomTagSpec],
    ) -> Result<FretBundle, BundleError> {
        static INDEX: OnceLock<Index> = OnceLock::new();
        let index = INDEX.get_or_init(|| {
            let mut index = Index::default();
            for package in PACKAGES {
                let Some(root) = self.roots.package_directory(package.id) else {
                    continue;
                };
                for asset in package.assets {
                    let Some(relative) = asset.uri.strip_prefix(package.id) else {
                        continue;
                    };
                    let path = format!("{root}{relative}");
                    let mut dir = String::new();
                    for name in path.split('/') {
                        index
                            .directories
                            .entry(dir.clone())
                            .or_default()
                            .insert(name.to_owned());
                        if !dir.is_empty() {
                            dir.push('/');
                        }
                        dir.push_str(name);
                    }
                    index.files.insert(path, asset.bytes);
                }
            }
            index
        });
        FretBundle::compile_borrowed_package(
            &App {
                index,
                manifest,
                source,
            },
            "app",
            tags,
        )
    }
}
