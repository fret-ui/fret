//! Disk reuse is opt-in for executable fixtures. Source and diagnostic callers stay on
//! the project compiler path. A failed read, verification or publication is a cache miss.

use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::UNIX_EPOCH,
};

use fret_data::{
    UiBlueprint,
    blueprint::host_tag_names,
    patch::{CompiledBundleOptions, CompiledModule, CustomTagSpec},
    runtime::FretBundle,
};
use fret_tooling::{catalog::ProjectCatalog, project::EmbeddedPackages, sha256};

fn registry_inputs(packages: &EmbeddedPackages, path: &Path, inputs: &mut Vec<u8>) {
    // EmbeddedPackages records a content digest and canonical URI before rewriting
    // dependency paths. The executable stamp covers the projection code itself.
    for name in packages.list(path) {
        let child = path.join(name);
        if let Some(origin) = packages.origin(&child) {
            inputs.extend_from_slice(origin.as_bytes());
            inputs.push(0);
        } else {
            registry_inputs(packages, &child, inputs);
        }
    }
}

pub(super) fn cache_path(
    packages: &EmbeddedPackages,
    files: &[(&str, &str)],
    tags: &[CustomTagSpec],
) -> Option<PathBuf> {
    if env::var_os("FRET_NO_TEST_CACHE").is_some()
        || env::var_os("FRET_WORKBENCH_STACK_CHILD").is_some()
    {
        return None;
    }
    let exe = env::current_exe().ok()?;
    let meta = exe.metadata().ok()?;
    let stamp = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    let target = crate::test_support::cargo_target_dir()?;
    let mut inputs = Vec::new();
    registry_inputs(packages, Path::new("registry"), &mut inputs);
    if inputs.is_empty() {
        return None;
    }
    // compile_project uses default options, manifest lints and the standard catalog.
    let compiler_tags = host_tag_names(ProjectCatalog::default().tags());
    let mount_tags = host_tag_names(tags);
    write!(
        inputs,
        "fixture-v2/default/{exe:?}/{}/{stamp:?}/{compiler_tags:?}/{mount_tags:?}/{files:?}",
        meta.len()
    )
    .ok()?;
    Some(
        target
            .join("fret-kits-blueprint-cache")
            .join(format!("{}.fretb", sha256(&inputs))),
    )
}

pub(super) struct Entry {
    path: PathBuf,
    _lock: fs::File,
}

impl Entry {
    pub(super) fn open(path: PathBuf) -> Option<Self> {
        fs::create_dir_all(path.parent()?).ok()?;
        let lock = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))
            .ok()?;
        lock.lock().ok()?;
        Some(Self { path, _lock: lock })
    }

    pub(super) fn read(&self, tags: &[CustomTagSpec]) -> Option<Arc<CompiledModule>> {
        let bytes = fs::read(&self.path).ok()?;
        let bundle = FretBundle::from_fretb(&bytes, &Default::default()).ok()?;
        let metadata = fs::read_to_string(self.path.with_extension("bindings")).ok()?;
        let (checksum, bindings) = metadata.split_once('\n')?;
        if checksum != binding_digest(&self.path, &bytes, bindings)? {
            return None;
        }
        let options = decode(bindings)?;
        CompiledModule::from_verified_bundle_with_options(bundle, tags, options).ok()
    }

    pub(super) fn publish(
        &self,
        blueprint: &UiBlueprint,
        module: &CompiledModule,
        files: &[(&str, &str)],
    ) -> Option<()> {
        let bundle = module.bundle()?;
        if (0..bundle.asset_count()).any(|id| bundle.asset(id).is_some_and(|asset| asset.kind == 1))
            && needs_icon_payloads(blueprint, files)?
        {
            return None;
        }
        let bytes = module.fretb_bytes()?;
        let bindings = encode(blueprint, module)?;
        let checksum = binding_digest(&self.path, bytes, &bindings)?;
        let metadata = format!("{checksum}\n{bindings}");
        atomic_write(&self.path.with_extension("bindings"), metadata.as_bytes()).ok()?;
        atomic_write(&self.path, bytes).ok()
    }
}

// Linking a registry includes its entire asset table, even for a text-only scene.
// SVG payloads live outside the image. Follow component names conservatively, including
// all same-named declarations and both sides of conditional branches.
fn needs_icon_payloads(blueprint: &UiBlueprint, files: &[(&str, &str)]) -> Option<bool> {
    let mut components = BTreeMap::<_, Vec<_>>::new();
    for node in blueprint.declarations("component") {
        let span = node.span;
        let bytes = blueprint.source_snapshot(span.file_id)?.bytes();
        let body =
            std::str::from_utf8(bytes.get(span.start..span.start.checked_add(span.len)?)?).ok()?;
        components
            .entry(node.arg(0)?.as_str()?)
            .or_default()
            .push(body);
    }
    let mut pending: Vec<_> = files.iter().map(|(_, source)| *source).collect();
    while let Some(body) = pending.pop() {
        for word in body.split(|c: char| !c.is_alphanumeric() && c != '_') {
            if matches!(word, "icon" | "image" | "Icon" | "Icons") {
                return Some(true);
            }
            if let Some(declarations) = components.remove(word) {
                pending.extend(declarations);
            }
        }
    }
    Some(false)
}

// Bind the two files to each other and to this input key, including after interrupted writes.
fn binding_digest(path: &Path, bytes: &[u8], bindings: &str) -> Option<String> {
    let key = path.file_stem()?.to_str()?;
    Some(sha256(
        format!("{key}{}{bindings}", sha256(bytes)).as_bytes(),
    ))
}

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // The per-key lock also excludes writers in other threads of this process.
    let tmp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = fs::write(&tmp, bytes).and_then(|()| {
        fs::rename(&tmp, path).or_else(|err| {
            if path.exists() && fs::remove_file(path).is_ok() {
                fs::rename(&tmp, path)
            } else {
                Err(err)
            }
        })
    });
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

// The image stores hashed bus keys. Keep their authored spellings and ABI field order
// alongside it, so a cached mount receives the same host bindings as a source mount.
fn encode(blueprint: &UiBlueprint, module: &CompiledModule) -> Option<String> {
    use std::fmt::Write as _;
    // Source-only row mappings cannot be reconstructed from the public entries.
    if module
        .bundle()?
        .entry_names()
        .ok()?
        .iter()
        .any(|name| !module.is_entry_template(name))
    {
        return None;
    }
    let mut out = String::new();
    for tag in ["extern", "action", "tokens"] {
        for node in blueprint.declarations(tag) {
            let name = node.arg(0)?.as_str()?;
            if name.contains(['\t', '\r', '\n']) {
                return None;
            }
            writeln!(out, "{tag}\t{name}").ok()?;
        }
    }
    for (id, ty) in &blueprint.host_types()?.nominal {
        if module.binding_type(*id)?.fields().is_some() {
            write!(out, "fields\t{id}").ok()?;
            for (name, _) in &ty.members {
                if name.contains(['\t', '\r', '\n']) {
                    return None;
                }
                write!(out, "\t{name}").ok()?;
            }
            out.push('\n');
        }
    }
    Some(out)
}

fn decode(metadata: &str) -> Option<CompiledBundleOptions> {
    let mut options = CompiledBundleOptions::default();
    let bindings = &mut options.bindings;
    for line in metadata.lines() {
        let mut parts = line.split('\t');
        let kind = parts.next()?;
        let name = parts.next()?;
        match kind {
            "extern" => bindings.externs.push(name.into()),
            "action" => bindings.actions.push(name.into()),
            "tokens" => bindings.token_schemas.push(name.into()),
            "fields" => {
                bindings
                    .record_fields
                    .insert(name.parse().ok()?, parts.map(str::to_owned).collect());
            }
            _ => return None,
        }
    }
    Some(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_image_requires_matching_intact_bindings() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("fixture.fretb");
        let source = "@fret(1)\nextern title: String\nexport component Scene() { text(title) }";
        let blueprint = fret_data::parse_blueprint(source).unwrap();
        let module = blueprint.clone().compile(&[]).unwrap();
        let entry = Entry::open(path.clone()).unwrap();
        assert!(entry.read(&[]).is_none());
        entry.publish(&blueprint, &module, &[]).unwrap();
        drop(entry);
        let entry = Entry::open(path.clone()).unwrap();
        let cached = entry.read(&[]).unwrap();
        assert_eq!(cached.fretb_bytes(), module.fretb_bytes());
        assert_eq!(
            cached.public_bundle_externs().unwrap(),
            module.public_bundle_externs().unwrap()
        );
        fs::write(path.with_extension("bindings"), "broken").unwrap();
        assert!(entry.read(&[]).is_none());
        entry.publish(&blueprint, &module, &[]).unwrap();
        fs::write(path, b"truncated").unwrap();
        assert!(entry.read(&[]).is_none());
    }
}
