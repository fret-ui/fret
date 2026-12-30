use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use fret_data::UiBlueprint;

#[path = "cache.rs"]
pub(super) mod cache;

pub(super) fn cache_enabled() -> bool {
    std::env::var_os("FRET_WORKBENCH_STACK_CHILD").is_none()
        && std::env::var_os("FRET_NO_TEST_CACHE").is_none()
}

pub(super) fn repository() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

pub(super) fn registries_dir() -> PathBuf {
    std::env::var_os("FRET_REGISTRIES_DIR")
        .map_or_else(|| repository().join("registries"), PathBuf::from)
}

pub(super) fn read_package(
    directory: &Path,
    mounted_at: &str,
    files: &mut Vec<(String, Vec<u8>)>,
) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = format!("{mounted_at}/{}", entry.file_name().to_string_lossy());
        if kind.is_dir() {
            read_package(&entry.path(), &path, files)?;
        } else if kind.is_file() {
            files.push((path, fs::read(entry.path())?));
        }
    }
    Ok(())
}

fn registry(directory: &'static str) -> Result<Arc<cache::Registry>, Box<dyn std::error::Error>> {
    let read = |root: PathBuf| {
        let path = root.join(directory);
        let prefix = format!("registries/{directory}");
        let mut files = Vec::new();
        read_package(&path, &prefix, &mut files)
            .map_err(|error| format!("read package at {}: {error}", path.display()))?;
        Ok(cache::Registry::snapshot(prefix, files))
    };
    if let Some(root) = std::env::var_os("FRET_REGISTRIES_DIR") {
        return read(root.into());
    }
    // Official sources are fixed for a non-watching process. Serialize only the
    // first read per directory, including the digest, across catalog workers.
    static OFFICIAL: OnceLock<Mutex<HashMap<&str, Arc<cache::Registry>>>> = OnceLock::new();
    let mut snapshots = OFFICIAL
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(snapshot) = snapshots.get(directory) {
        return Ok(Arc::clone(snapshot));
    }
    let snapshot = read(registries_dir())?;
    snapshots.insert(directory, Arc::clone(&snapshot));
    Ok(snapshot)
}

pub(super) struct Entry<'a> {
    pub path: &'a str,
    pub deny: &'a [&'a str],
    pub allow: &'a [&'a str],
}

impl<'a> From<&'a str> for Entry<'a> {
    fn from(path: &'a str) -> Self {
        Self {
            path,
            deny: &[],
            allow: &[],
        }
    }
}

pub(super) fn compile<'a>(
    entry: impl Into<Entry<'a>>,
    modules: &[(&str, &str)],
    registries: &[(&str, &str)],
    tags: &[fret_data::patch::CustomTagSpec],
) -> Result<UiBlueprint, Box<dyn std::error::Error>> {
    sources(entry, modules, registries)?.compile(tags)
}

pub(super) fn sources<'a>(
    entry: impl Into<Entry<'a>>,
    modules: &[(&str, &str)],
    registries: &[(&str, &str)],
) -> Result<cache::Package, Box<dyn std::error::Error>> {
    let Entry {
        path: entry,
        deny,
        allow,
    } = entry.into();
    let mut manifest = format!(
        "[package]\nname = \"host_example\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"src/{entry}\"\n\n[dependencies]\n"
    );
    for (id, directory) in registries {
        use std::fmt::Write;
        writeln!(
            manifest,
            "\"@fret_ui/{id}\" = {{ path = \"../registries/{directory}\" }}"
        )?;
    }
    if !deny.is_empty() || !allow.is_empty() {
        use std::fmt::Write;
        writeln!(manifest, "\n[lints]")?;
        for name in deny {
            writeln!(manifest, "{name} = \"deny\"")?;
        }
        for name in allow {
            writeln!(manifest, "{name} = \"allow\"")?;
        }
    }
    let mut files = vec![("host-example/fret.toml".into(), manifest.into_bytes())];
    files.extend(modules.iter().map(|(path, source)| {
        (
            format!("host-example/src/{path}"),
            source.as_bytes().to_vec(),
        )
    }));
    let mut package = cache::Package::new(files);
    for directory in registry_directories(registries) {
        package.add_registry(registry(directory)?);
    }
    Ok(package)
}

pub(super) fn registry_directories<'a>(
    registries: &'a [(&'a str, &'a str)],
) -> impl Iterator<Item = &'static str> + 'a {
    [
        "fret-ui-app",
        "fret-ui-studio",
        "fret-ui-icons",
        "fret-ui-game",
        "recipes/hud",
        "stories",
    ]
    .into_iter()
    .filter(|&directory| {
        directory == "fret-ui-icons"
            || (directory == "fret-ui-app"
                && registries
                    .iter()
                    .any(|(_, dependency)| *dependency == "fret-ui-studio"))
            || registries
                .iter()
                .any(|(_, dependency)| *dependency == "stories" || *dependency == directory)
    })
}
