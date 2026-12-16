use super::{BuiltinAssetProvider, PACKAGES};
use fret_data::{
    asset::PackageSourceProvider,
    patch::CustomTagSpec,
    runtime::{BundleError, FretBundle},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock},
};

#[derive(Default)]
struct Index {
    files: BTreeMap<String, EmbeddedFile>,
    directories: BTreeMap<String, BTreeSet<String>>,
}

struct EmbeddedFile {
    bytes: &'static [u8],
    module: OnceLock<Arc<str>>,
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
    fn shared_source(&self, path: &str) -> Option<Arc<str>> {
        let file = self.index.files.get(path)?;
        if let Some(text) = file.module.get() {
            return Some(text.clone());
        }
        let text = std::str::from_utf8(file.bytes).ok()?;
        Some(file.module.get_or_init(|| Arc::from(text)).clone())
    }
    fn source(&self, path: &str) -> Option<&[u8]> {
        match path {
            "app/fret.toml" => Some(self.manifest.as_bytes()),
            "app/src/main.fret" => Some(self.source.as_bytes()),
            _ => self.index.files.get(path).map(|file| file.bytes),
        }
    }
}
impl BuiltinAssetProvider {
    /// Compile a borrowed App entry with explicit dependencies and a host tag catalog.
    /// The manifest entry is `src/main.fret`. Libraries are siblings of the App,
    /// e.g. `../fret-ui-studio`. Embedded module text is shared after its first parse.
    /// The borrowed application entry is copied into each new syntax snapshot.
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
                    index.files.insert(
                        path,
                        EmbeddedFile {
                            bytes: asset.bytes,
                            module: OnceLock::new(),
                        },
                    );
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
