//! Content-addressed example package cache. The binary is unmodified ABI v1. Its companion
//! carries the source-only fields consumed by UiBlueprint::from_package_compilation.
use std::{
    collections::{BTreeMap, HashMap},
    env, fs, io,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

use fret_compiler::{
    CompileOutput, EmitSource, HostType, MaterialShaderParam, MaterialShaderParamType,
    MaterialShaderRef, MaterialShaderSite, MemoryPackageFs, NodeSource, ProjectedSource,
    RowTemplateEntry,
};
use fret_data::{
    UiBlueprint, blueprint::host_tag_names, patch::CustomTagSpec, runtime::FretBundle,
};
use fret_loader::{Blake3Hasher, NominalTypeKind};

type Key = [u8; 32];
type File = (String, Vec<u8>);
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn field(hash: &mut Blake3Hasher, bytes: &[u8]) {
    hash.update(&(bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

struct Cache {
    fingerprint: Key,
    root: PathBuf,
    // Keep an old executable's cache alive if another build starts concurrently.
    _lease: fs::File,
}

fn hex(key: &Key) -> String {
    use std::fmt::Write;
    key.iter().fold(String::with_capacity(64), |mut s, byte| {
        write!(s, "{byte:02x}").expect("writing to String");
        s
    })
}

fn cache_generation(parent: &Path, namespace: &str, fingerprint: Key) -> Option<Cache> {
    let dir = parent.join(format!("fret-example-blueprints-{namespace}"));
    let builder = &mut fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if let Err(error) = builder.create(&dir)
        && error.kind() != io::ErrorKind::AlreadyExists
    {
        return None;
    }
    let metadata = dir.symlink_metadata().ok()?;
    if !metadata.is_dir() || dir.canonicalize().ok()? != dir {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o077 != 0 || metadata.uid() != env::home_dir()?.metadata().ok()?.uid()
        {
            return None;
        }
    }
    let _guard = lock_entry(&dir.join("generations")).ok()?;
    let root = dir.join(hex(&fingerprint));
    fs::create_dir_all(&root).ok()?;
    if root.canonicalize().ok()? != root {
        return None;
    }
    let lease = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("lease"))
        .ok()?;
    lease.lock_shared().ok()?;
    let probe = root.join(format!("write-{}", std::process::id()));
    drop(fs::File::create_new(&probe).ok()?);
    fs::remove_file(probe).ok()?;
    for entry in fs::read_dir(&dir).ok()?.flatten() {
        let old = entry.path();
        let name = entry.file_name();
        let bytes = name.as_encoded_bytes();
        if old == root
            || bytes.len() != 64
            || !bytes.iter().all(u8::is_ascii_hexdigit)
            || !entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            continue;
        }
        if let Ok(file) = fs::File::options().write(true).open(old.join("lease"))
            && file.try_lock().is_ok()
        {
            drop(file);
            let _ = fs::remove_dir_all(old);
        }
    }
    Some(Cache {
        fingerprint,
        root,
        _lease: lease,
    })
}

fn identity() -> Option<Cache> {
    let exe = env::current_exe().ok()?.canonicalize().ok()?;
    let metadata = exe.metadata().ok()?;
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let mut hash = Blake3Hasher::new();
    hash.update(b"fret-example-cache-v1");
    field(&mut hash, exe.as_os_str().as_encoded_bytes());
    hash.update(&metadata.len().to_le_bytes());
    hash.update(&modified.as_nanos().to_le_bytes());
    let repository = super::repository().canonicalize().ok()?;
    let fingerprint = hash.finalize();
    let mut namespace = Blake3Hasher::new();
    field(
        &mut namespace,
        env::home_dir()?.as_os_str().as_encoded_bytes(),
    );
    field(&mut namespace, repository.as_os_str().as_encoded_bytes());
    // Cargo appends a build hash to test binaries. Keep the family stable on rebuild.
    let stem = exe.file_stem()?.to_str()?;
    let family = stem
        .rsplit_once('-')
        .filter(|(_, suffix)| suffix.len() == 16 && suffix.bytes().all(|b| b.is_ascii_hexdigit()))
        .map_or(stem, |(name, _)| name);
    field(&mut namespace, family.as_bytes());
    let namespace = hex(&namespace.finalize());
    let target = exe
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "target") || p.join("CACHEDIR.TAG").is_file());
    env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .into_iter()
        .chain(target.map(Path::to_owned))
        .chain([env::temp_dir()])
        .filter_map(|dir| dir.canonicalize().ok())
        .filter(|dir| !dir.starts_with(&repository))
        .find_map(|dir| cache_generation(&dir, &namespace, fingerprint))
}

#[test]
fn cache_prunes_only_unused_generations_in_its_own_namespace() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let first = cache_generation(&parent, "first", [1; 32]).unwrap();
    let old = first.root.clone();
    let other = cache_generation(&parent, "second", [1; 32]).unwrap().root;
    let current = cache_generation(&parent, "first", [2; 32]).unwrap();
    assert!(old.exists());
    drop(first);
    let next = cache_generation(&parent, "first", [2; 32]).unwrap();
    assert_eq!(next.root, current.root);
    assert!(!old.exists());
    assert!(other.exists());
}

pub(super) fn digest(files: &[File]) -> Key {
    let mut hash = Blake3Hasher::new();
    for (path, contents) in files {
        field(&mut hash, path.as_bytes());
        field(&mut hash, contents);
    }
    hash.finalize()
}

fn key(executable: &Key, inputs: &[Key], names: &[String]) -> Key {
    let mut hash = Blake3Hasher::new();
    hash.update(executable);
    hash.update(&(inputs.len() as u64).to_le_bytes());
    for input in inputs {
        hash.update(input);
    }
    for name in names {
        field(&mut hash, name.as_bytes());
    }
    hash.finalize()
}

pub(super) fn compile(
    files: Vec<File>,
    inputs: &[Key],
    tags: &[CustomTagSpec],
) -> Result<UiBlueprint> {
    static IDENTITY: OnceLock<Option<Cache>> = OnceLock::new();
    static RAM: OnceLock<Mutex<HashMap<Key, UiBlueprint>>> = OnceLock::new();
    let Some(cache) = IDENTITY.get_or_init(identity) else {
        return Ok(UiBlueprint::from_package_files_with_tags(
            "host-example",
            files,
            tags,
        )?);
    };
    let names = host_tag_names(tags);
    let key = key(&cache.fingerprint, inputs, &names);
    let ram = RAM.get_or_init(Default::default);
    let lookup = || {
        ram.lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
    };
    if let Some(hit) = lookup() {
        return Ok(hit);
    }
    let path = cache.root.join(hex(&key)).with_extension("fretb");
    // Only serialize cold builds of this key. Closing the file also releases
    // the OS lock if a nextest process is killed mid-compile.
    let mut hit = load(&path, &key, &files);
    let _lock = if hit.is_none() {
        let lock = lock_entry(&path).ok();
        if let Some(hit) = lookup() {
            return Ok(hit);
        }
        hit = load(&path, &key, &files);
        lock
    } else {
        None
    };
    let blueprint = if let Some(hit) = hit {
        hit
    } else {
        let mut package = MemoryPackageFs::new();
        for (path, bytes) in &files {
            package.insert_bytes(path.clone(), bytes.clone());
        }
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        let output = fret_compiler::compile_package_with_host_tags(
            &package,
            "host-example",
            None,
            &Default::default(),
            &names,
        );
        let Some(blueprint) = restore(&files, &output) else {
            // Keep the source loader's complete diagnostics and error type.
            return Ok(UiBlueprint::from_package_files_with_tags(
                "host-example",
                files,
                tags,
            )?);
        };
        if _lock.is_some() {
            let _ = publish(&path, &key, &output);
        }
        blueprint
    };
    ram.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, blueprint.clone());
    Ok(blueprint)
}

fn lock_entry(path: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(path.parent().expect("cache directory"))?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    Ok(lock)
}

fn restore(files: &[File], output: &CompileOutput) -> Option<UiBlueprint> {
    let bundle = FretBundle::from_fretb(output.fretb.as_deref()?, &Default::default()).ok()?;
    UiBlueprint::from_package_compilation(files.iter().cloned(), [], &bundle, output).ok()
}

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = fs::write(&tmp, bytes).and_then(|()| {
        fs::rename(&tmp, path).or_else(|err| {
            // While holding the per-key lock, replace any corrupt/stale file cleanly on Windows.
            if path.exists() && fs::remove_file(path).is_ok() {
                fs::rename(&tmp, path)
            } else {
                Err(err)
            }
        })
    });
    if result.is_err() {
        let _ = fs::remove_file(tmp);
        if fs::read(path).is_ok_and(|other| other == bytes) {
            return Ok(());
        }
    }
    result
}

// Keep the file a real .fretb. Bind both files to the input key so a torn
// pair, a stale companion or a corrupt image always results in a cache miss.
fn checksum(key: &Key, bytes: &[u8], metadata: &[u8]) -> Key {
    let mut hash = Blake3Hasher::new();
    hash.update(key);
    field(&mut hash, bytes);
    field(&mut hash, metadata);
    hash.finalize()
}

type Span = (u32, u32);
type Material = (
    String,
    u64,
    u32,
    Vec<(String, String, String, bool, bool)>,
    Vec<(String, Span)>,
);

// Keep named types distinct from Other, even when their spellings coincide.
const PARAM_TYPES: &[MaterialShaderParamType] = {
    use MaterialShaderParamType::*;
    &[
        Bool, Int, U64, Number, Ratio, RatioScale, Length, Angle, Duration, Color, Vec2, Vec3,
        Vec4, Image,
    ]
};

fn encode_material(shader: &MaterialShaderRef) -> Option<Material> {
    let params = shader
        .params
        .iter()
        .map(|p| {
            let ty = match &p.ty {
                MaterialShaderParamType::Other(name) => format!("other:{name}"),
                ty => PARAM_TYPES
                    .iter()
                    .position(|known| known == ty)?
                    .to_string(),
            };
            Some((
                p.name.clone(),
                ty,
                p.wire_type.clone(),
                p.nullable,
                p.has_default,
            ))
        })
        .collect::<Option<_>>()?;
    let sites = shader
        .sites
        .iter()
        .map(|s| (s.path.clone(), s.span))
        .collect();
    Some((
        shader.name.clone(),
        shader.param_schema_hash,
        shader.byte_size,
        params,
        sites,
    ))
}

fn decode_material(
    (name, param_schema_hash, byte_size, params, sites): Material,
) -> Option<MaterialShaderRef> {
    let params = params
        .into_iter()
        .map(|(name, ty, wire_type, nullable, has_default)| {
            let ty = if let Some(name) = ty.strip_prefix("other:") {
                MaterialShaderParamType::Other(name.into())
            } else {
                PARAM_TYPES.get(ty.parse::<usize>().ok()?)?.clone()
            };
            Some(MaterialShaderParam {
                name,
                ty,
                wire_type,
                nullable,
                has_default,
            })
        })
        .collect::<Option<_>>()?;
    let sites = sites
        .into_iter()
        .map(|(path, span)| MaterialShaderSite { path, span })
        .collect();
    Some(MaterialShaderRef {
        name,
        param_schema_hash,
        byte_size,
        params,
        sites,
    })
}

type Metadata = (
    Vec<Material>,
    Vec<(u16, u32, String, Span, Span, String, Option<String>)>,
    Vec<(String, Span)>,
    Vec<(u32, String, Span)>,
    BTreeMap<u16, String>,
    Vec<(String, String, String)>,
    Vec<String>,
    Vec<(u16, u8, String, Vec<(String, Option<u16>)>)>,
    BTreeMap<String, u16>,
    Vec<([u8; 16], Vec<u8>)>,
    Vec<(
        String,
        String,
        Option<Span>,
        String,
        Option<String>,
        Option<(String, Span, String)>,
    )>,
);

fn publish(path: &Path, key: &Key, output: &CompileOutput) -> Result<()> {
    let Some(bytes) = output.fretb.as_deref() else {
        return Ok(());
    };
    // Opaque compiler models cannot be reconstructed outside fret-compiler.
    if output.public_interface.as_ref().is_some_and(|model| {
        let bus = model.host_bus_namespaces();
        !bus.externs().is_empty() || !bus.actions().is_empty()
    }) || output
        .diagnostics
        .iter()
        .any(|d| d.severity == fret_compiler::Severity::Error)
    {
        return Ok(());
    }
    let Some(materials) = output
        .material_shaders
        .iter()
        .map(encode_material)
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(());
    };
    let metadata = serde_json::to_vec(&(
        materials,
        output
            .node_sources
            .iter()
            .map(|n| {
                (
                    n.owner,
                    n.record,
                    &n.path,
                    n.span,
                    n.position,
                    &n.component,
                    &n.handle,
                )
            })
            .collect::<Vec<_>>(),
        output
            .projected_sources
            .iter()
            .map(|s| (&s.path, s.span))
            .collect::<Vec<_>>(),
        output
            .emit_sources
            .iter()
            .map(|s| (s.dag, &s.path, s.span))
            .collect::<Vec<_>>(),
        &output.global_sources,
        output
            .row_templates
            .iter()
            .map(|s| (&s.path, &s.reference, &s.rom_entry))
            .collect::<Vec<_>>(),
        &output.internal_row_entries,
        output
            .host_types
            .nominal
            .iter()
            .map(|(id, t)| (id, t.kind as u8, &t.name, &t.members))
            .collect::<Vec<_>>(),
        &output.host_types.actions,
        &output.icon_assets,
        output
            .diagnostics
            .iter()
            .map(|d| {
                (
                    &d.code,
                    &d.path,
                    d.span,
                    &d.message,
                    &d.suggestion,
                    d.related_spans
                        .first()
                        .map(|r| (&r.path, r.span, &r.message)),
                )
            })
            .collect::<Vec<_>>(),
    ))?;
    let mut companion = checksum(key, bytes, &metadata).to_vec();
    companion.extend_from_slice(&metadata);
    atomic_write(&path.with_extension("meta"), &companion)?;
    atomic_write(path, bytes)?;
    Ok(())
}

fn load(path: &Path, key: &Key, files: &[File]) -> Option<UiBlueprint> {
    let bytes = fs::read(path).ok()?;
    let companion = fs::read(path.with_extension("meta")).ok()?;
    let (expected, metadata) = companion.split_at_checked(32)?;
    if checksum(key, &bytes, metadata) != expected {
        return None;
    }
    let (
        materials,
        nodes,
        projected,
        emits,
        globals,
        rows,
        internal,
        types,
        actions,
        icons,
        warnings,
    ): Metadata = serde_json::from_slice(metadata).ok()?;
    let mut output = CompileOutput::default();
    output.fretb = Some(bytes);
    output.material_shaders = materials
        .into_iter()
        .map(decode_material)
        .collect::<Option<_>>()?;
    for (owner, record, path, span, position, component, handle) in nodes {
        let mut node = NodeSource::default();
        node.owner = owner;
        node.record = record;
        node.path = path;
        node.span = span;
        node.position = position;
        node.component = component;
        node.handle = handle;
        output.node_sources.push(node);
    }
    for (path, span) in projected {
        output
            .projected_sources
            .push(ProjectedSource { path, span });
    }
    for (dag, path, span) in emits {
        output.emit_sources.push(EmitSource { dag, path, span });
    }
    output.global_sources = globals;
    for (path, reference, rom_entry) in rows {
        output.row_templates.push(RowTemplateEntry {
            path,
            reference,
            rom_entry,
        });
    }
    output.internal_row_entries = internal;
    for (id, kind, name, members) in types {
        output.host_types.nominal.insert(
            id,
            HostType {
                kind: NominalTypeKind::from_u8(kind)?,
                name,
                members,
            },
        );
    }
    output.host_types.actions = actions;
    output.icon_assets = icons;
    for (code, path, span, message, suggestion, related) in warnings {
        let mut warning = fret_compiler::CompilerDiagnostic::default();
        warning.severity = fret_compiler::Severity::Warning;
        warning.code = code;
        warning.path = path;
        warning.span = span;
        warning.message = message;
        warning.suggestion = suggestion;
        if let Some((path, span, message)) = related {
            let mut site = fret_compiler::RelatedSpan::default();
            site.path = path;
            site.span = span;
            site.message = message;
            warning.related_spans = site.into();
        }
        output.diagnostics.push(warning);
    }
    restore(files, &output)
}
