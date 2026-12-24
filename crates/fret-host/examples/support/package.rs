use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use fret_data::UiBlueprint;

#[cfg(test)]
#[path = "cache.rs"]
mod cache;

struct Registry {
    files: Vec<(String, Vec<u8>)>,
    #[cfg(test)]
    digest: OnceLock<[u8; 32]>,
}

type PackageFiles = Arc<Registry>;

fn registry(directory: &Path, mounted_at: &str) -> io::Result<PackageFiles> {
    let mut files = Vec::new();
    read_package(directory, mounted_at, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(Arc::new(Registry {
        files,
        #[cfg(test)]
        digest: OnceLock::new(),
    }))
}

#[cfg(test)]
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

fn cached_registry_package(directory: &Path, mounted_at: &str) -> io::Result<PackageFiles> {
    if std::env::var_os("FRET_REGISTRIES_DIR").is_some() {
        return registry(directory, mounted_at);
    }
    static CACHE: OnceLock<Mutex<HashMap<(PathBuf, String), PackageFiles>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (directory.to_path_buf(), mounted_at.to_owned());
    if let Some(existing) = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&key)
    {
        return Ok(Arc::clone(existing));
    }
    let shared = registry(directory, mounted_at)?;
    cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(key, Arc::clone(&shared));
    Ok(shared)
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
    // The manifest includes the entry, registries and lint levels.
    #[cfg(test)]
    let mut inputs = cache_enabled().then(|| vec![cache::digest(&files)]);
    let root = registries_dir();
    for directory in [
        "fret-ui-app",
        "fret-ui-studio",
        "fret-ui-icons",
        "fret-ui-game",
        "recipes/hud",
        "stories",
    ] {
        if directory == "fret-ui-icons"
            || (directory == "fret-ui-app"
                && registries
                    .iter()
                    .any(|(_, dependency)| *dependency == "fret-ui-studio"))
            || registries
                .iter()
                .any(|(_, dependency)| *dependency == "stories" || *dependency == directory)
        {
            let package = root.join(directory);
            let cached = cached_registry_package(&package, &format!("registries/{directory}"))
                .map_err(|error| format!("read package at {}: {error}", package.display()))?;
            #[cfg(test)]
            if let Some(inputs) = &mut inputs {
                inputs.push(*cached.digest.get_or_init(|| cache::digest(&cached.files)));
            }
            files.extend(cached.files.iter().cloned());
        }
    }
    #[cfg(test)]
    if let Some(inputs) = inputs {
        return cache::compile(files, &inputs, tags);
    }
    Ok(UiBlueprint::from_package_files_with_tags(
        "host-example",
        files,
        tags,
    )?)
}
