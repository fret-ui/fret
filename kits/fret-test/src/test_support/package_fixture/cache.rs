//! Disk reuse is opt-in for executable fixtures. Source and diagnostic callers stay on
//! the project compiler path. A failed read, verification or publication is a cache miss.

use std::{
    collections::HashMap,
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::UNIX_EPOCH,
};

use fret_data::{
    UiBlueprint,
    blueprint::host_tag_names,
    patch::{BundleRowTemplate, CompiledBundleOptions, CompiledModule, CustomTagSpec},
    runtime::FretBundle,
};
use fret_tooling::{catalog::ProjectCatalog, project::EmbeddedPackages, sha256};

fn ram_cache() -> &'static Mutex<HashMap<PathBuf, Arc<CompiledModule>>> {
    static RAM: OnceLock<Mutex<HashMap<PathBuf, Arc<CompiledModule>>>> = OnceLock::new();
    RAM.get_or_init(Default::default)
}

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

fn build_cache_path(
    packages: &EmbeddedPackages,
    kind: &str,
    discriminator: &str,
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
        "fixture-v5/{kind}/{exe:?}/{}/{stamp:?}/{compiler_tags:?}/{mount_tags:?}/{discriminator}",
        meta.len()
    )
    .ok()?;
    Some(
        target
            .join("fret-kits-blueprint-cache")
            .join(format!("{}.fretb", sha256(&inputs))),
    )
}

pub(super) fn cache_path(
    packages: &EmbeddedPackages,
    files: &[(&str, &str)],
    tags: &[CustomTagSpec],
) -> Option<PathBuf> {
    build_cache_path(packages, "default", &format!("{files:?}"), tags)
}

pub(super) fn entry_cache_path(
    packages: &EmbeddedPackages,
    uri: &str,
    tags: &[CustomTagSpec],
) -> Option<PathBuf> {
    build_cache_path(packages, "entry", uri, tags)
}

pub(super) fn ram_get(path: &Path) -> Option<Arc<CompiledModule>> {
    ram_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(path)
        .cloned()
}

pub(super) fn ram_put(path: PathBuf, module: Arc<CompiledModule>) {
    ram_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path, module);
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

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn read(&self, tags: &[CustomTagSpec]) -> Option<Arc<CompiledModule>> {
        if let Some(hit) = ram_get(&self.path) {
            return Some(hit);
        }
        let bytes = fs::read(&self.path).ok()?;
        let bundle = FretBundle::from_fretb(&bytes, &Default::default()).ok()?;
        let metadata = fs::read_to_string(self.path.with_extension("bindings")).ok()?;
        let (checksum, bindings) = metadata.split_once('\n')?;
        if checksum != binding_digest(&self.path, &bytes, bindings)? {
            return None;
        }
        let (options, icons) = decode(bindings)?;
        let mut module =
            CompiledModule::from_verified_bundle_with_options(bundle, tags, options).ok()?;
        if !icons.is_empty() {
            module = module.with_icons(icons);
        }
        ram_put(self.path.clone(), Arc::clone(&module));
        Some(module)
    }

    pub(super) fn publish(&self, blueprint: &UiBlueprint, module: &CompiledModule) -> Option<()> {
        let bytes = module.fretb_bytes()?;
        let bindings = encode(blueprint, module)?;
        let checksum = binding_digest(&self.path, bytes, &bindings)?;
        let metadata = format!("{checksum}\n{bindings}");
        atomic_write(&self.path.with_extension("bindings"), metadata.as_bytes()).ok()?;
        atomic_write(&self.path, bytes).ok()
    }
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

fn write_hex(out: &mut String, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.reserve(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    let (chunks, remainder) = hex.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(chunks.len());
    for &[hi, lo] in chunks {
        out.push((nibble(hi)? << 4) | nibble(lo)?);
    }
    Some(out)
}

// The image stores hashed bus keys and SVG icon digests. Keep authored host spellings,
// ABI field order, row-template site mappings, and verified SVG icon payloads alongside
// it so a cached mount behaves identically to a source mount.
fn encode(blueprint: &UiBlueprint, module: &CompiledModule) -> Option<String> {
    use std::fmt::Write as _;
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
            for (name, _) in ty.members() {
                if name.contains(['\t', '\r', '\n']) {
                    return None;
                }
                write!(out, "\t{name}").ok()?;
            }
            out.push('\n');
        }
    }
    let (row_templates, internal_row_entries) = module.row_template_options();
    for entry in internal_row_entries {
        if entry.contains(['\t', '\r', '\n']) {
            return None;
        }
        writeln!(out, "row_entry\t{entry}").ok()?;
    }
    for mapping in row_templates {
        if mapping.reference().contains(['\t', '\r', '\n'])
            || mapping.entry().contains(['\t', '\r', '\n'])
        {
            return None;
        }
        writeln!(
            out,
            "row_map\t{}\t{}\t{}\t{}",
            mapping.site().0,
            mapping.site().1,
            mapping.reference(),
            mapping.entry()
        )
        .ok()?;
    }
    for (digest, svg) in blueprint.icon_assets() {
        out.push_str("icon\t");
        write_hex(&mut out, digest);
        out.push('\t');
        write_hex(&mut out, svg);
        out.push('\n');
    }
    Some(out)
}

type DecodedCache = (CompiledBundleOptions, Vec<([u8; 16], fret_render::Icon)>);

fn decode(metadata: &str) -> Option<DecodedCache> {
    let mut options = CompiledBundleOptions::default();
    let mut icons = Vec::new();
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
            "row_entry" => options.internal_row_entries.push(name.into()),
            "row_map" => {
                let owner = name.parse().ok()?;
                let record = parts.next()?.parse().ok()?;
                let reference = parts.next()?;
                let entry = parts.next()?;
                options.row_templates.push(BundleRowTemplate::new(
                    (owner, record),
                    reference.into(),
                    entry.into(),
                ));
            }
            "icon" => {
                let digest_bytes = decode_hex(name)?;
                let digest: [u8; 16] = digest_bytes.try_into().ok()?;
                let svg_bytes = decode_hex(parts.next()?)?;
                let icon = fret_render::Icon::from_svg_bytes(&svg_bytes)?;
                icons.push((digest, icon));
            }
            _ => return None,
        }
    }
    Some((options, icons))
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
        entry.publish(&blueprint, &module).unwrap();
        drop(entry);
        // Bypass RAM to verify disk deserialization directly.
        ram_cache().lock().unwrap().remove(&path);
        let entry = Entry::open(path.clone()).unwrap();
        let cached = entry.read(&[]).unwrap();
        assert_eq!(cached.fretb_bytes(), module.fretb_bytes());
        assert_eq!(
            cached.public_bundle_externs().unwrap(),
            module.public_bundle_externs().unwrap()
        );
        ram_cache().lock().unwrap().remove(&path);
        fs::write(path.with_extension("bindings"), "broken").unwrap();
        assert!(entry.read(&[]).is_none());
        entry.publish(&blueprint, &module).unwrap();
        ram_cache().lock().unwrap().remove(&path);
        fs::write(&path, b"truncated").unwrap();
        assert!(entry.read(&[]).is_none());
    }

    #[test]
    fn published_image_preserves_embedded_svg_icon_payloads() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("icon-fixture.fretb");
        let svg = r#"<svg viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg"><path d="M2 8h12"/></svg>"#;
        let files = vec![
            (
                "app/fret.toml".to_owned(),
                b"[package]\nname = \"app\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"src/main.fret\"\n[assets]\ninclude = [\"assets/*.svg\"]\n"
                    .to_vec(),
            ),
            ("app/assets/check.svg".to_owned(), svg.as_bytes().to_vec()),
            (
                "app/src/main.fret".to_owned(),
                b"@fret(1)\nexport component Scene() { icon &glyph(asset(\"assets/check.svg\"), size: 16dp) }\n"
                    .to_vec(),
            ),
        ];
        let blueprint = UiBlueprint::from_package_files_with_tags("app", files, &[]).unwrap();
        assert!(
            !blueprint.icon_assets().is_empty(),
            "expected verified SVG icon payload in source compilation"
        );
        let module = blueprint.clone().compile(&[]).unwrap();
        let entry = Entry::open(path.clone()).unwrap();
        entry.publish(&blueprint, &module).unwrap();
        drop(entry);
        ram_cache().lock().unwrap().remove(&path);
        let entry = Entry::open(path.clone()).unwrap();
        let cached = entry.read(&[]).unwrap();
        assert_eq!(cached.fretb_bytes(), module.fretb_bytes());

        let mut tree = fret_core::UiTree::new();
        let mut store = fret_data::DataStore::new();
        let mount = cached
            .mount(&mut tree, &mut store, "Scene", Default::default())
            .unwrap();
        let glyph = mount.named_node("glyph").unwrap();
        assert!(
            matches!(tree.kind(glyph), Some(fret_core::NodeKind::Icon(icon)) if !icon.paths().is_empty()),
            "cached binary mount must retain decoded vector icon payload"
        );
    }

    #[test]
    fn published_image_preserves_internal_row_templates() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("row-template-fixture.fretb");
        let files = vec![
            (
                "app/fret.toml".to_owned(),
                b"[package]\nname = \"app\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"src/main.fret\"\n"
                    .to_vec(),
            ),
            (
                "app/src/left.fret".to_owned(),
                br#"@fret(1)
export component Left() wraps headless::TreeView {
    col(row_template: "Row", row_height: 20) {
        scroll_view(axis: .y) { host_slot(key: "content") @wire(headless::TreeView::Content) as part content }
    }
}

export component Row() wraps headless::TreeView::Item {
    state label: String = ""
    row as export part item { text &label(f"Left: {label}") }
}
"#
                .to_vec(),
            ),
            (
                "app/src/main.fret".to_owned(),
                br#"@fret(1)
import { Left } from "./left.fret"

export component Main() {
    col { Left &left() }
}

export component Row() { text &label("Public row") }
"#
                .to_vec(),
            ),
        ];
        let catalog = ProjectCatalog::default();
        let tags = catalog.tags();
        let blueprint = UiBlueprint::from_package_files_with_tags("app", files, tags).unwrap();
        let module = blueprint.clone().compile(tags).unwrap();
        assert!(
            module
                .bundle()
                .unwrap()
                .entry_names()
                .unwrap()
                .iter()
                .any(|name| !module.is_entry_template(name)),
            "fixture must include an internal row_template entry"
        );
        let entry = Entry::open(path.clone()).unwrap();
        entry.publish(&blueprint, &module).unwrap();
        drop(entry);
        ram_cache().lock().unwrap().remove(&path);
        let entry = Entry::open(path.clone()).unwrap();
        let cached = entry.read(tags).unwrap();
        assert_eq!(cached.entry_template_names(), module.entry_template_names());

        let mut tree = fret_core::UiTree::new();
        let mut store = fret_data::DataStore::new();
        let mount = cached
            .mount(&mut tree, &mut store, "Main", Default::default())
            .unwrap();
        assert_eq!(
            mount.resolve_entry_template(mount.root(), "Row"),
            Some("Row")
        );
        let left = mount.named_node("left").unwrap();
        let resolved = mount
            .resolve_entry_template(left, "Row")
            .expect("cached binary mount must resolve internal row_template");
        assert!(!cached.is_entry_template(resolved));
    }

    #[test]
    fn module_level_state_and_computed_bypass_binary_disk_cache() {
        let component_only = "@fret(1)\nexport component Main() {\n    state local: Int = 1\n    text(f\"{local}\")\n}\n";
        let module_state =
            "@fret(1)\nstate shared: Int = 1\nexport component Main() { text(f\"{shared}\") }\n";
        let module_computed = "@fret(1)\ncomputed derived: Int = 2\nexport component Main() { text(f\"{derived}\") }\n";
        assert!(!super::super::has_module_state_or_computed(&[(
            "src/main.fret",
            component_only
        )]));
        assert!(super::super::has_module_state_or_computed(&[(
            "src/main.fret",
            module_state
        )]));
        assert!(super::super::has_module_state_or_computed(&[(
            "src/main.fret",
            module_computed
        )]));
    }
}
