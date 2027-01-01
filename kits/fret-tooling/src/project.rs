//! Host-supplied package reads for the canonical Fret compiler.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use fret_compiler::{
    CompileOutput, CompilerDiagnostic, ComponentContracts, PackageFs, ResolvedLintConfig,
    SourceModuleLink,
};
use fret_data::{
    BlueprintError, UiBlueprint,
    asset::AssetUri,
    patch::CompiledModule,
    runtime::{BundleError, FretBundle},
};

use crate::{Diagnostic, Source};

pub(crate) type ProjectedSourceSpan<'a> = (&'a Source, (u32, u32));

mod embedded;

pub use embedded::EmbeddedPackages;
pub use fret_compiler::diagnostics::{BUILTIN_LINT_RULES, LintLevel, find_lint_rule, suggest_lint};
pub use fret_compiler::{
    AbiSnapshot, CompileOptions, ForwardedRoot, LibraryApiSnapshot, MANIFEST_FILENAME,
    MemoryPackageFs, PackageManifest, PackageRole, WorkspaceManifest, blake3_64, diff_app_abi,
    diff_library_api, normalize_contained_path, parse_manifest,
};

/// Resolve loose-document lint settings once per command, including invalid flags.
pub fn standalone_check_options(
    flags: &[(String, LintLevel)],
) -> (CompileOptions, Vec<Diagnostic>) {
    let mut policy = ResolvedLintConfig::default();
    let diagnostics = policy
        .apply_overrides(flags, "<command line>")
        .into_iter()
        .map(|item| Diagnostic::from_compiler(item, "<command line>", None))
        .collect();
    (
        CompileOptions::default().with_standalone_lint_policy(policy),
        diagnostics,
    )
}

/// Applies the warnings group to diagnostics produced outside the compiler.
pub fn apply_check_lints(diagnostics: &mut Vec<Diagnostic>, flags: &[(String, LintLevel)]) {
    let warnings_forbid = flags
        .iter()
        .any(|(key, level)| key == "warnings" && *level == LintLevel::Forbid);
    let warnings_level = if warnings_forbid {
        Some(LintLevel::Forbid)
    } else {
        flags
            .iter()
            .rev()
            .find(|(key, _)| key == "warnings")
            .map(|(_, level)| *level)
    };
    match warnings_level {
        Some(LintLevel::Allow) => {
            diagnostics.retain(|item| {
                item.severity == crate::Severity::Error || item.lint_info().is_some()
            });
        }
        Some(LintLevel::Deny | LintLevel::Forbid) => {
            for item in diagnostics.iter_mut() {
                if item.severity == crate::Severity::Warning && item.lint_info().is_none() {
                    item.severity = crate::Severity::Error;
                }
            }
        }
        _ => {}
    }
}

/// Splits a v1 package import into its package ID and `[exports]` key.
pub fn package_import(path: &str) -> Option<(&str, String)> {
    let scope = if path.starts_with('@') {
        path.find('/')? + 1
    } else {
        0
    };
    let end = path
        .get(scope..)?
        .find('/')
        .map_or(path.len(), |end| scope + end);
    let package = path.get(..end)?;
    if scope == end || package.is_empty() || package.contains(['.', '\\', ':']) {
        return None;
    }
    let Some(subpath) = path.get(end + 1..) else {
        return Some((package, ".".into()));
    };
    let relative =
        normalize_contained_path(&fret_compiler::MemoryPackageFs::new(), "", "", subpath).ok()?;
    (!relative.is_empty()).then(|| (package, format!("./{relative}")))
}

pub(crate) fn parse_manifest_metadata(
    source: &str,
) -> (Option<PackageManifest>, Vec<CompilerDiagnostic>) {
    // Package compilation resolves the enclosing workspace and validates its inherited lints.
    let (package, _, diagnostics) = parse_manifest(
        &MemoryPackageFs::new(),
        "",
        source,
        Some(&WorkspaceManifest::default()),
    );
    (package, diagnostics)
}

/// Parses a package manifest when only its authored metadata is needed.
pub fn read_manifest(source: &str) -> Result<PackageManifest, String> {
    read_manifest_with_workspace(source, None)
}

/// Parses a package's authored metadata using its enclosing workspace's lint configuration.
pub fn read_manifest_with_workspace(
    source: &str,
    workspace: Option<&WorkspaceManifest>,
) -> Result<PackageManifest, String> {
    let (package, _, diagnostics) = parse_manifest(&MemoryPackageFs::new(), "", source, workspace);
    if let Some(error) = diagnostics
        .iter()
        .find(|item| item.severity == fret_compiler::Severity::Error)
    {
        return Err(format!("{}: {}", error.code, error.message));
    }
    package.ok_or_else(|| "expected a [package] table in fret.toml".into())
}

/// Reads the workspace declaration, distinguishing a package-only file from an invalid workspace.
pub fn read_workspace_manifest(source: &str) -> Result<Option<WorkspaceManifest>, String> {
    if toml::from_str::<toml::Table>(source).is_ok_and(|table| !table.contains_key("workspace")) {
        return Ok(None);
    }
    let (_, workspace, diagnostics) = parse_manifest(&MemoryPackageFs::new(), "", source, None);
    if let Some(error) = diagnostics
        .iter()
        .find(|item| item.severity == fret_compiler::Severity::Error)
    {
        return Err(format!("{}: {}", error.code, error.message));
    }
    Ok(workspace)
}

/// Finds the closest workspace declaration inside the caller's read boundary.
/// An invalid declaration still owns diagnostics at that directory.
pub fn enclosing_workspace(
    package: &Path,
    boundary: Option<&Path>,
    mut read: impl FnMut(&Path) -> Option<String>,
) -> Option<(PathBuf, Result<WorkspaceManifest, String>)> {
    let boundary = boundary.or_else(|| package.ancestors().last())?;
    for ancestor in package
        .ancestors()
        .take_while(|path| path.starts_with(boundary))
    {
        let manifest = ancestor.join(MANIFEST_FILENAME);
        let Some(source) = read(&manifest) else {
            continue;
        };
        match read_workspace_manifest(&source) {
            Ok(Some(workspace)) => return Some((ancestor.to_owned(), Ok(workspace))),
            Ok(None) => {}
            Err(error) => {
                return Some((
                    ancestor.to_owned(),
                    Err(format!("{}: {error}", manifest.display())),
                ));
            }
        }
    }
    None
}

/// Reports whether a `Cargo.toml` document declares a `[workspace]` table.
pub fn cargo_manifest_has_workspace(source: &str) -> bool {
    toml::from_str::<toml::Table>(source).is_ok_and(|manifest| manifest.contains_key("workspace"))
}

/// Extracts `[package].name` from a TOML manifest without requiring full validation.
pub fn manifest_package_name(source: &str) -> Option<String> {
    toml::from_str::<toml::Table>(source)
        .ok()?
        .get("package")?
        .get("name")?
        .as_str()
        .map(str::to_owned)
}

/// Package inputs selected by the canonical linker in the project's physical filesystem.
#[derive(Debug, Default)]
pub struct ProjectPackages {
    manifests: BTreeMap<PathBuf, PackageManifest>,
    dependencies: BTreeMap<PathBuf, BTreeMap<String, PathBuf>>,
}

impl ProjectPackages {
    /// Transfers the selected manifests and dependency graph to a project index.
    pub fn into_parts(
        self,
    ) -> (
        BTreeMap<PathBuf, PackageManifest>,
        BTreeMap<PathBuf, BTreeMap<String, PathBuf>>,
    ) {
        (self.manifests, self.dependencies)
    }

    /// Resolved package manifests indexed by physical path.
    pub fn manifests(&self) -> &BTreeMap<PathBuf, PackageManifest> {
        &self.manifests
    }

    /// Dependency names mapped to resolved paths for each originating package.
    pub fn dependencies(&self) -> &BTreeMap<PathBuf, BTreeMap<String, PathBuf>> {
        &self.dependencies
    }
}

/// Resolves the actual package graph without requiring the source to parse or type-check.
pub fn resolve_project_packages(fs: &impl PackageFs, root: &Path) -> Option<ProjectPackages> {
    let anchor = root.ancestors().last()?;
    let package = root
        .strip_prefix(anchor)
        .ok()?
        .to_str()?
        .replace(std::path::MAIN_SEPARATOR, "/");
    let relative = ProjectFiles::new(
        |file: &Path| fs.read_bytes(anchor.join(file).to_str()?),
        |dir: &Path| fs.list_dir(anchor.join(dir).to_str()?),
        |file: &Path| {
            anchor
                .join(file)
                .to_str()
                .is_none_or(|path| fs.is_symlink_escape(path))
        },
    )
    .with_asset_image_extent(|file| fs.asset_image_extent(anchor.join(file).to_str()?));
    let resolution = fret_compiler::resolve_packages(&relative, &package);
    Some(ProjectPackages {
        manifests: resolution
            .manifests
            .into_iter()
            .map(|(path, manifest)| (anchor.join(path), manifest))
            .collect(),
        dependencies: resolution
            .dependencies
            .into_iter()
            .map(|(from, edges)| {
                let edges = edges
                    .into_iter()
                    .map(|(name, to)| (name, anchor.join(to)))
                    .collect();
                (anchor.join(from), edges)
            })
            .collect(),
    })
}

/// The shared compiler filesystem used by the CLI and language server.
#[derive(Debug)]
pub struct ProjectFiles<Read, List, Escapes, Extent = fn(&Path) -> Option<(u32, u32)>> {
    read: Read,
    list: List,
    escapes: Escapes,
    extent: Extent,
}

impl<Read, List, Escapes> ProjectFiles<Read, List, Escapes>
where
    Read: Fn(&Path) -> Option<Vec<u8>>,
    List: Fn(&Path) -> Option<Vec<String>>,
    Escapes: Fn(&Path) -> bool,
{
    /// Adapts host callbacks for reading, listing and detecting escaping paths.
    pub fn new(read: Read, list: List, escapes: Escapes) -> Self {
        Self {
            read,
            list,
            escapes,
            extent: |_| None,
        }
    }

    /// Supplies verified host extents using the same paths passed to the file reader.
    pub fn with_asset_image_extent<Extent>(
        self,
        extent: Extent,
    ) -> ProjectFiles<Read, List, Escapes, Extent>
    where
        Extent: Fn(&Path) -> Option<(u32, u32)>,
    {
        ProjectFiles {
            read: self.read,
            list: self.list,
            escapes: self.escapes,
            extent,
        }
    }
}

impl<Read, List, Escapes, Extent> PackageFs for ProjectFiles<Read, List, Escapes, Extent>
where
    Read: Fn(&Path) -> Option<Vec<u8>>,
    List: Fn(&Path) -> Option<Vec<String>>,
    Escapes: Fn(&Path) -> bool,
    Extent: Fn(&Path) -> Option<(u32, u32)>,
{
    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        (self.read)(Path::new(path))
    }

    fn asset_image_extent(&self, path: &str) -> Option<(u32, u32)> {
        (self.extent)(Path::new(path))
    }

    fn list_dir(&self, path: &str) -> Option<Vec<String>> {
        let mut names = (self.list)(Path::new(path))?;
        names.sort_unstable();
        Some(names)
    }

    fn is_symlink_escape(&self, path: &str) -> bool {
        (self.escapes)(Path::new(path))
    }
}

type CheckedModule = Result<Option<Arc<CompiledModule>>, Arc<BlueprintError>>;

/// Results and captured inputs of a project compilation attempt.
#[derive(Debug)]
pub struct ProjectCompilation {
    /// Findings emitted while resolving and checking the project.
    pub diagnostics: Vec<Diagnostic>,
    bundle: Option<FretBundle>,
    abi: Option<AbiSnapshot>,
    /// Indexed source revisions keyed by physical path.
    pub sources: BTreeMap<PathBuf, Source>,
    pub(crate) component_contracts: ComponentContracts,
    asset_paths: BTreeMap<String, BTreeSet<String>>,
    lints: ResolvedLintConfig,
    pub(crate) manifest_uri: String,
    anchor: PathBuf,
    package: String,
    files: BTreeMap<String, Vec<u8>>,
    image_extents: BTreeMap<String, Option<(u32, u32)>>,
    origins: BTreeMap<PathBuf, String>,
    manifests: BTreeMap<PathBuf, PackageManifest>,
    entry: Option<String>,
    compiler_output: CompileOutput,
    library_stats: fret_compiler::query::QueryStats,
    checked: OnceLock<CheckedModule>,
}

impl ProjectCompilation {
    /// CompiledLibrary query activity for this request, including the root itself.
    pub fn library_query_stats(&self) -> fret_compiler::query::QueryStats {
        self.library_stats
    }

    /// The loader-verified App image from this compilation.
    pub fn bundle(&self) -> Option<&FretBundle> {
        self.bundle.as_ref()
    }

    /// The exact bytes of the loader-verified App image.
    pub fn fretb(&self) -> Option<&[u8]> {
        self.bundle()?;
        self.compiler_output.fretb.as_deref()
    }

    /// Checked custom shader references from the linked App, Library or Mod sources.
    pub fn material_shaders(&self) -> &[fret_compiler::MaterialShaderRef] {
        &self.compiler_output.material_shaders
    }

    /// Consumes the compilation and returns the verified App bytes.
    pub fn into_fretb(self) -> Option<Vec<u8>> {
        self.bundle.and(self.compiler_output.fretb)
    }

    /// The ABI snapshot associated with this compilation.
    pub fn abi(&self) -> Option<&AbiSnapshot> {
        self.abi.as_ref()
    }

    /// Consumes the compilation and returns its ABI snapshot.
    pub fn into_abi(self) -> Option<AbiSnapshot> {
        self.abi
    }

    /// Compares a baseline against this App with the candidate package's resolved lint levels.
    pub fn diff_abi(&self, baseline: &AbiSnapshot) -> Option<Vec<Diagnostic>> {
        let candidate = self.abi.as_ref()?;
        Some(
            diff_app_abi(baseline, candidate, &self.lints, &self.manifest_uri)
                .into_iter()
                .map(|item| Diagnostic::from_compiler(item, &self.manifest_uri, None))
                .collect(),
        )
    }

    /// The selected package's declared role, when its manifest could be read.
    pub fn package_role(&self) -> Option<PackageRole> {
        self.manifests
            .get(&self.anchor.join(&self.package))
            .map(|manifest| manifest.role())
    }

    /// A checked library's public source API.
    pub fn library_api(&self) -> Option<&LibraryApiSnapshot> {
        self.compiler_output.library_api_snapshot.as_ref()
    }

    /// Resolves a public component name through the selected library's facades.
    pub fn has_library_entry(&self, name: &str) -> Option<bool> {
        use fret_compiler::LibrarySymbol;
        let api = self.library_api()?;
        Some(api.exports.values().any(|mut symbols| {
            let mut segments = name.split("::").peekable();
            while let Some(segment) = segments.next() {
                match symbols.get(segment) {
                    Some(LibrarySymbol::Component { .. }) => return segments.peek().is_none(),
                    Some(LibrarySymbol::Namespace { module }) => {
                        let Some(exports) = api.namespaces.get(module) else {
                            return false;
                        };
                        symbols = exports;
                    }
                    _ => return false,
                }
            }
            false
        }))
    }

    pub(crate) fn projected_sources(&self) -> Result<Vec<ProjectedSourceSpan<'_>>, &str> {
        self.compiler_output
            .projected_sources
            .iter()
            .map(|site| {
                self.sources
                    .get(&self.anchor.join(site.path()))
                    .map(|source| (source, site.span()))
                    .ok_or(site.path())
            })
            .collect()
    }

    /// Consumes the compilation and returns the library API snapshot.
    pub fn into_library_api(self) -> Option<LibraryApiSnapshot> {
        self.compiler_output.library_api_snapshot
    }

    /// Compares a library baseline using the candidate package's resolved lint levels.
    pub fn diff_library_api(&self, baseline: &LibraryApiSnapshot) -> Option<Vec<Diagnostic>> {
        let candidate = self.library_api()?;
        Some(
            diff_library_api(baseline, candidate, &self.lints, &self.manifest_uri)
                .into_iter()
                .map(|item| Diagnostic::from_compiler(item, &self.manifest_uri, None))
                .collect(),
        )
    }

    /// Whether a source URI names one of the selected library's public facade modules.
    pub fn matches_facade(&self, uri: &AssetUri) -> bool {
        self.facade_paths()
            .filter_map(|path| self.sources.get(&self.anchor.join(path)))
            .any(|source| source.uri() == uri.as_str() || self.export_source(uri) == Some(source))
    }

    /// Borrows the entry document if it was resolved and captured.
    pub fn entry_source(&self) -> Option<&Source> {
        self.sources.get(&self.anchor.join(self.entry.as_ref()?))
    }

    /// Checks whether a URI refers to the entry directly or through an export.
    pub fn matches_entry(&self, uri: &AssetUri) -> bool {
        self.entry_source().is_some_and(|entry| {
            entry.uri() == uri.as_str() || self.export_source(uri) == Some(entry)
        })
    }

    /// Identifies the compiler input behind a public package facade.
    pub fn export_source(&self, uri: &AssetUri) -> Option<&Source> {
        let package = uri.package_id()?;
        let (root, manifest) = self
            .manifests
            .iter()
            .find(|(_, manifest)| manifest.name() == package)?;
        let (_, export) = package_import(uri.as_str())?;
        self.sources
            .get(&root.join(manifest.exports().get(&export)?))
    }

    /// Builds a source-backed adapter for consumers needing `MountedBundle` and bindgen metadata.
    pub fn blueprint(&self) -> Result<Option<UiBlueprint>, BlueprintError> {
        let Some(bundle) = self.bundle().filter(|_| self.abi.is_some()) else {
            return Ok(None);
        };
        let files = self
            .package_files()
            .map(|(name, bytes)| (name.clone(), bytes.clone()));
        let facades: Vec<_> = self
            .facade_paths()
            .filter_map(|path| {
                let relative = path.to_str()?.replace(std::path::MAIN_SEPARATOR, "/");
                normalize_contained_path(&MemoryPackageFs::new(), "", "", &relative).ok()
            })
            .collect();
        let roots = self.entry.iter().chain(&facades).map(String::as_str);
        UiBlueprint::from_package_compilation(files, roots, bundle, &self.compiler_output).map(Some)
    }

    /// Checks the frozen source snapshot against the standard runtime registrations.
    /// Repeated inspections of the same snapshot share the module and its source locations.
    pub fn checked_module(&self) -> CheckedModule {
        self.checked
            .get_or_init(|| {
                self.blueprint()
                    .and_then(|blueprint| {
                        blueprint
                            .map(|blueprint| {
                                blueprint.compile(crate::catalog::ProjectCatalog::standard().tags())
                            })
                            .transpose()
                    })
                    .map_err(Arc::new)
            })
            .clone()
    }

    /// Pairs compiler file IDs with the corresponding source revisions.
    pub fn source_file_ids(&self) -> impl Iterator<Item = (u32, &Source)> {
        self.checked_sources().map(|(id, _, source)| (id, source))
    }

    pub(crate) fn checked_sources(&self) -> impl Iterator<Item = (u32, &str, &Source)> {
        self.package_files()
            .filter(|(name, bytes)| name.ends_with(".fret") && std::str::from_utf8(bytes).is_ok())
            .enumerate()
            .filter_map(|(id, (name, _))| {
                Some((
                    id as u32,
                    name.as_str(),
                    self.sources.get(&self.anchor.join(name))?,
                ))
            })
    }

    pub(crate) fn module_link(&self, path: &str) -> Option<&SourceModuleLink> {
        self.compiler_output.source_links.get(path)
    }

    pub(crate) fn facade_paths(&self) -> impl Iterator<Item = PathBuf> + '_ {
        let root = Path::new(&self.package);
        self.manifests
            .get(&self.anchor.join(root))
            .into_iter()
            .flat_map(move |manifest| manifest.exports().values().map(move |path| root.join(path)))
    }

    pub(crate) fn schema_source_uri(&self, path: &str, source: &Source) -> String {
        self.schema_module_uri(path)
            .unwrap_or_else(|| source.uri().to_owned())
    }

    pub(crate) fn schema_module_uri(&self, path: &str) -> Option<String> {
        let module = self.module_link(path)?;
        let relative = Path::new(path)
            .strip_prefix(module.package_root())
            .ok()
            .and_then(Path::to_str)
            .unwrap_or(path);
        Some(self.schema_uri(module.package_root(), module.package(), relative))
    }

    pub(crate) fn schema_asset_uris(&self) -> impl Iterator<Item = String> + '_ {
        self.asset_paths.iter().flat_map(move |(root, paths)| {
            self.manifests
                .get(&self.anchor.join(root))
                .into_iter()
                .flat_map(move |manifest| {
                    paths
                        .iter()
                        .map(move |path| self.schema_uri(root, manifest.name(), path))
                })
        })
    }

    fn schema_uri(&self, package_root: &str, package: &str, relative: &str) -> String {
        if package_root == self.package {
            relative.to_owned()
        } else if package.starts_with('@') {
            format!("{package}/{relative}")
        } else {
            format!("package://{package}/{relative}")
        }
    }

    /// Maps compiler file IDs to logical document URIs.
    pub fn source_uris(&self) -> BTreeMap<u32, &str> {
        self.source_file_ids()
            .map(|(id, source)| (id, source.uri()))
            .collect()
    }

    /// Exact compiler inputs, including manifests and non-source assets.
    pub fn input_files(&self) -> impl Iterator<Item = (PathBuf, &[u8])> {
        self.files
            .iter()
            .map(|(path, bytes)| (self.anchor.join(path), bytes.as_slice()))
    }

    /// Replaces the per-path provenance used to fingerprint inputs.
    pub fn set_input_origins(&mut self, origins: BTreeMap<PathBuf, String>) {
        self.origins = origins;
    }

    /// Hashes the ordered input fingerprints, including consulted image extents.
    pub fn input_digest(&self) -> String {
        let inputs = self.input_fingerprints().collect::<Vec<_>>();
        crate::sha256(&serde_json::to_vec(&inputs).expect("inputs are JSON serializable"))
    }

    /// Fingerprints file bytes and every consulted host extent, including absent extents.
    pub fn input_fingerprints(&self) -> impl Iterator<Item = (PathBuf, String)> + '_ {
        self.files
            .keys()
            .chain(
                self.image_extents
                    .keys()
                    .filter(|key| !self.files.contains_key(*key)),
            )
            .map(|name| {
                let path = self.anchor.join(name);
                let input = (
                    self.origins.get(&path),
                    self.sources.get(&path).map(Source::uri),
                    self.files.get(name).map(|bytes| crate::sha256(bytes)),
                );
                let encoded = if let Some(extent) = self.image_extents.get(name) {
                    serde_json::to_vec(&(input, extent))
                } else {
                    serde_json::to_vec(&input)
                };
                let digest = crate::sha256(&encoded.expect("input is JSON serializable"));
                (path, digest)
            })
    }

    pub(crate) fn app_source_pair(&self, file: u32) -> Option<(&str, &str)> {
        let entry = self.entry.as_deref()?;
        let (source, _) = self
            .package_files()
            .filter(|(name, bytes)| name.ends_with(".fret") && std::str::from_utf8(bytes).is_ok())
            .nth(file as usize)?;
        let prefix = format!("{}/src/", self.package);
        source.starts_with(&prefix).then_some((entry, source))
    }

    pub(crate) fn recompile_sources(&self, sources: &[(&str, String)]) -> Option<Self> {
        let mut captured = MemoryPackageFs::new();
        for (name, bytes) in &self.files {
            let bytes = sources
                .iter()
                .find_map(|(path, text)| (*path == name).then_some(text.as_bytes()))
                .unwrap_or(bytes);
            captured.insert_bytes(name, bytes.to_vec());
        }
        let relative = |path: &Path| {
            Some(
                path.strip_prefix(&self.anchor)
                    .ok()?
                    .to_str()?
                    .replace(std::path::MAIN_SEPARATOR, "/"),
            )
        };
        let fs = ProjectFiles::new(
            |file: &Path| captured.read_bytes(&relative(file)?),
            |dir: &Path| captured.list_dir(&relative(dir)?),
            |_| false,
        )
        .with_asset_image_extent(|file| {
            self.image_extents.get(&relative(file)?).copied().flatten()
        });
        compile_project(&fs, &self.anchor.join(&self.package), |path| {
            self.sources.get(path).map_or_else(
                || path.display().to_string(),
                |source| source.uri().to_owned(),
            )
        })
    }

    /// Resolves an import to a source in the captured compiler inputs.
    pub fn import_target(&self, source: &Path, authored: &str) -> Option<&Source> {
        let path = source.strip_prefix(&self.anchor).ok()?.to_str()?;
        if let Some(module) = self.module_link(path) {
            return self
                .sources
                .get(&self.anchor.join(module.imports().get(authored)?));
        }
        let directory = source.parent()?;
        let (root, manifest) = directory
            .ancestors()
            .find_map(|path| self.manifests.get_key_value(path))?;
        if authored.starts_with("./") || authored.starts_with("../") {
            let target = join_relative(directory, authored)?;
            return target
                .starts_with(root.join("src"))
                .then(|| self.sources.get(&target))?;
        }
        let (id, export) = package_import(authored)?;
        let dependency = manifest.dependencies().get(id);
        if dependency.is_none() && manifest.mod_target()?.target() != id {
            return None;
        }
        let (root, manifest) = if let Some(path) = dependency.and_then(|spec| spec.path()) {
            self.manifests.get_key_value(&join_relative(root, path)?)?
        } else {
            let mut candidates = self
                .manifests
                .iter()
                .filter(|(_, manifest)| manifest.name() == id);
            let candidate = candidates.next()?;
            if candidates.next().is_some() {
                return None;
            }
            candidate
        };
        self.sources
            .get(&root.join(manifest.exports().get(&export)?))
    }

    fn package_files(&self) -> impl Iterator<Item = (&String, &Vec<u8>)> {
        let entry = self
            .entry
            .as_ref()
            .and_then(|entry| self.files.get_key_value(entry));
        entry.into_iter().chain(
            self.files
                .iter()
                .filter(|(name, _)| Some(*name) != self.entry.as_ref()),
        )
    }
}

fn join_relative(root: &Path, relative: &str) -> Option<PathBuf> {
    Path::new(relative)
        .components()
        .try_fold(root.to_owned(), |mut path, part| {
            match part {
                Component::Normal(name) => path.push(name),
                Component::CurDir => {}
                Component::ParentDir if path.pop() => {}
                _ => return None,
            }
            Some(path)
        })
}

/// Compiles the actual package and captures the authored modules read by the compiler.
pub fn compile_project(
    fs: &impl PackageFs,
    package_root: &Path,
    source_uri: impl Fn(&Path) -> String,
) -> Option<ProjectCompilation> {
    compile_project_with_source_budget(fs, package_root, source_uri, None)
}

/// Compiles with cumulative raw-source admission before handing bytes to the compiler.
pub fn compile_project_with_source_budget(
    fs: &impl PackageFs,
    package_root: &Path,
    source_uri: impl Fn(&Path) -> String,
    budget: Option<&std::cell::RefCell<crate::sandbox::SourceBudget>>,
) -> Option<ProjectCompilation> {
    ProjectCompileSession::default().compile_with_options(
        fs,
        package_root,
        source_uri,
        budget,
        CompileOptions::default(),
    )
}

/// Reusable compiler state for one workspace. Each call reads the current filesystem
/// and applies its own budget. Concurrent calls borrow independent databases, so no
/// lock is held during compilation or across host callbacks.
#[derive(Debug, Default)]
pub struct ProjectCompileSession {
    lint_overrides: Vec<(String, LintLevel)>,
    idle: Mutex<Vec<CompilerState>>,
}

#[derive(Debug)]
struct CompilerState {
    db: fret_compiler::query::QueryDb,
    sources: BTreeMap<PathBuf, Source>,
}

impl CompilerState {
    fn new() -> Self {
        Self {
            db: fret_compiler::query::QueryDb::new(65_536),
            sources: BTreeMap::new(),
        }
    }

    fn can_retain(&self, project: &ProjectCompilation) -> bool {
        const MAX_RETAINED_INPUTS: usize = 4096;
        const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;
        // Keep small inactive graphs for entry switching. A large removed package
        // should release its resources even when the next graph is tiny.
        const HISTORY_BYTES: usize = 4 * 1024 * 1024;
        let bytes = self.db.graph_input_bytes();
        let snapshots = self
            .sources
            .values()
            .map(|s| s.text().len())
            .fold(0, usize::saturating_add);
        let captured = project
            .files
            .values()
            .map(Vec::len)
            .fold(0, usize::saturating_add);
        self.db.graph_input_count() <= MAX_RETAINED_INPUTS
            && bytes.saturating_add(snapshots) <= MAX_INPUT_BYTES
            && bytes.saturating_sub(captured) <= HISTORY_BYTES
    }
}

impl ProjectCompileSession {
    /// Applies command policy consistently to disk, installed and embedded package projections.
    #[must_use]
    pub fn with_lint_overrides(mut self, flags: Vec<(String, LintLevel)>) -> Self {
        self.lint_overrides = flags;
        self
    }

    /// Borrows the command-level lint settings applied to project inputs.
    pub fn lint_overrides(&self) -> &[(String, LintLevel)] {
        &self.lint_overrides
    }

    /// Compile using the default host policy.
    pub fn compile(
        &self,
        fs: &impl PackageFs,
        package_root: &Path,
        source_uri: impl Fn(&Path) -> String,
    ) -> Option<ProjectCompilation> {
        self.compile_with_options(
            fs,
            package_root,
            source_uri,
            None,
            CompileOptions::default(),
        )
    }

    /// Compile with request-local admission limits and compiler options.
    pub fn compile_with_options(
        &self,
        fs: &impl PackageFs,
        package_root: &Path,
        source_uri: impl Fn(&Path) -> String,
        budget: Option<&std::cell::RefCell<crate::sandbox::SourceBudget>>,
        options: CompileOptions,
    ) -> Option<ProjectCompilation> {
        let options = if self.lint_overrides.is_empty() || !options.uses_default_lints() {
            options
        } else {
            options.with_lint_overrides(self.lint_overrides.clone())
        };
        // Sequential requests share the most recently used graph, including
        // libraries common to different roots. No IDs escape through the result.
        let state = self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let mut state = state.unwrap_or_else(CompilerState::new);
        state.db.reset_stats();
        let project = compile_project_in(&mut state, fs, package_root, source_uri, budget, options);
        if project
            .as_ref()
            .is_some_and(|project| state.can_retain(project))
        {
            const MAX_IDLE: usize = 8;
            let evicted = {
                let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
                let evicted = (idle.len() == MAX_IDLE).then(|| idle.remove(0));
                idle.push(state);
                evicted
            };
            drop(evicted);
        }
        project
    }
}

fn compile_project_in(
    state: &mut CompilerState,
    fs: &impl PackageFs,
    package_root: &Path,
    source_uri: impl Fn(&Path) -> String,
    budget: Option<&std::cell::RefCell<crate::sandbox::SourceBudget>>,
    options: CompileOptions,
) -> Option<ProjectCompilation> {
    // The virtual filesystem uses slash-separated, drive-independent paths.
    let anchor = package_root.ancestors().last()?;
    let package = package_root
        .strip_prefix(anchor)
        .ok()?
        .to_str()?
        .replace(std::path::MAIN_SEPARATOR, "/");
    let path = |relative: &str| anchor.join(relative);
    let sources = std::cell::RefCell::new(BTreeMap::<PathBuf, Source>::new());
    let files = std::cell::RefCell::new(BTreeMap::<String, Vec<u8>>::new());
    let image_extents = std::cell::RefCell::new(BTreeMap::new());
    let fs = ProjectFiles::new(
        |relative: &Path| {
            let relative = relative.to_str()?;
            if let Some(bytes) = files.borrow().get(relative) {
                return Some(bytes.clone());
            }
            let physical = path(relative);
            if budget.is_some_and(|budget| budget.borrow().error().is_some()) {
                return None;
            }
            let bytes = fs.read_bytes(physical.to_str()?)?;
            if physical.extension().is_some_and(|ext| ext == "fret") {
                let uri = source_uri(&physical);
                if budget.is_some_and(|budget| !budget.borrow_mut().admit(&uri, bytes.len())) {
                    return None;
                }
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    let source = state
                        .sources
                        .get(&physical)
                        .filter(|source| source.text() == text && source.uri() == uri)
                        .cloned()
                        .unwrap_or_else(|| Source::new(uri, text));
                    sources.borrow_mut().insert(physical, source);
                }
            }
            files
                .borrow_mut()
                .insert(relative.to_owned(), bytes.clone());
            Some(bytes)
        },
        |directory: &Path| fs.list_dir(anchor.join(directory).to_str()?),
        |relative: &Path| {
            anchor
                .join(relative)
                .to_str()
                .is_none_or(|path| fs.is_symlink_escape(path))
        },
    )
    .with_asset_image_extent(|relative| {
        let relative = relative.to_str()?;
        *image_extents
            .borrow_mut()
            .entry(relative.to_owned())
            .or_insert_with(|| fs.asset_image_extent(path(relative).to_str()?))
    });
    #[cfg(test)]
    PROJECT_COMPILATIONS.set(PROJECT_COMPILATIONS.get() + 1);
    let tags =
        fret_data::blueprint::host_tag_names(crate::catalog::ProjectCatalog::default().tags());
    let tags: Vec<_> = tags.iter().map(String::as_str).collect();
    let mut compiler_output = state
        .db
        .compile_package_output(&fs, &package, None, &options, None, &tags, true);
    compiler_output.fretpak = None;
    let manifest_uri = source_uri(&package_root.join(MANIFEST_FILENAME));
    let mut diagnostic_sources = BTreeMap::new();
    let mut diagnostics = compiler_output
        .diagnostics
        .iter()
        .cloned()
        .map(|diagnostic| {
            let physical = path(&diagnostic.path);
            let mut adapted = if let Some(source) = sources.borrow().get(&physical) {
                Diagnostic::from_compiler(diagnostic, source.uri(), Some(source))
            } else {
                let (uri, source) =
                    diagnostic_sources
                        .entry(physical.clone())
                        .or_insert_with(|| {
                            let uri = source_uri(&physical);
                            let source = fs
                                .read_utf8(&diagnostic.path)
                                .map(|text| Source::new(&uri, text));
                            (uri, source)
                        });
                Diagnostic::from_compiler(diagnostic, uri, source.as_ref())
            };
            adapted.resolve_related_targets(|relative| {
                let related_physical = path(relative);
                let cached = sources
                    .borrow()
                    .get(&related_physical)
                    .map(|source| (source.uri().to_owned(), Some(source.version().to_owned())));
                if let Some(found) = cached {
                    return Some(found);
                }
                let (uri, source) = diagnostic_sources
                    .entry(related_physical.clone())
                    .or_insert_with(|| {
                        let uri = source_uri(&related_physical);
                        let source = fs.read_utf8(relative).map(|text| Source::new(&uri, text));
                        (uri, source)
                    });
                Some((
                    uri.clone(),
                    source.as_ref().map(|source| source.version().to_owned()),
                ))
            });
            adapted
        })
        .collect::<Vec<_>>();
    let bundle = compiler_output.fretb.as_deref().and_then(|bytes| {
        match FretBundle::from_fretb(bytes, &options.mount_profile) {
            Ok(bundle) => Some(bundle),
            Err(error) => {
                diagnostics.push(bundle_diagnostic(&manifest_uri, error));
                None
            }
        }
    });
    let files = files.into_inner();
    let manifests: BTreeMap<_, _> = files
        .iter()
        .filter_map(|(relative, bytes)| {
            let physical = path(relative);
            if physical.file_name()?.to_str()? != MANIFEST_FILENAME {
                return None;
            }
            let (manifest, diagnostics) = parse_manifest_metadata(std::str::from_utf8(bytes).ok()?);
            if diagnostics
                .iter()
                .any(|item| item.severity == fret_compiler::Severity::Error)
            {
                return None;
            }
            Some((physical.parent()?.to_owned(), manifest?))
        })
        .collect();
    // Captured files and source links use the compiler's normalized module paths.
    let package =
        normalize_contained_path(&MemoryPackageFs::new(), "", "", &package).unwrap_or(package);
    let entry = manifests
        .get(&path(&package))
        .and_then(|manifest| manifest.entry())
        .map(|entry| {
            Path::new(&package)
                .join(entry)
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/")
        });
    state.sources = sources.borrow().clone();
    Some(ProjectCompilation {
        library_stats: state
            .db
            .stats(fret_compiler::query::QueryKind::CompiledLibrary),
        diagnostics,
        bundle,
        abi: compiler_output.abi_snapshot.take(),
        sources: sources.into_inner(),
        component_contracts: std::mem::take(&mut compiler_output.component_contracts),
        asset_paths: std::mem::take(&mut compiler_output.asset_paths),
        lints: std::mem::take(&mut compiler_output.lints),
        manifest_uri,
        anchor: anchor.to_owned(),
        package,
        files,
        image_extents: image_extents.into_inner(),
        origins: BTreeMap::new(),
        manifests,
        entry,
        compiler_output,
        checked: OnceLock::new(),
    })
}

#[cfg(test)]
thread_local! {
    static PROJECT_COMPILATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn bundle_diagnostic(uri: &str, error: BundleError) -> Diagnostic {
    let mut diagnostic = Diagnostic::unresolved(uri, error.to_string());
    diagnostic.code = "E608";
    diagnostic
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_lints_take_precedence_over_session_defaults() {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "app/fret.toml",
            "[package]\nname='app'\nrole='app'\nversion='1.0.0'\nentry='main.fret'",
        );
        fs.insert_text(
            "app/main.fret",
            "@fret(1)\nexport component Main() { row() @transition(prop: .bg, duration: 80ms) }",
        );
        let session = ProjectCompileSession::default()
            .with_lint_overrides(vec![("no_raw_duration".into(), LintLevel::Deny)]);
        let compile = |opts| {
            session
                .compile_with_options(
                    &fs,
                    Path::new("app"),
                    |path| path.display().to_string(),
                    None,
                    opts,
                )
                .unwrap()
        };
        let allow = vec![("no_raw_duration".into(), LintLevel::Allow)];
        for opts in [
            standalone_check_options(&allow).0,
            CompileOptions::default().with_lint_overrides(allow),
        ] {
            let allowed = compile(opts);
            assert!(
                allowed.fretb().is_some() && allowed.diagnostics.is_empty(),
                "{:?}",
                allowed.diagnostics
            );
        }
        assert!(
            compile(CompileOptions::default().with_lint_overrides(Vec::new()))
                .fretb()
                .is_some()
        );
        assert!(compile(CompileOptions::default()).fretb().is_none());
    }

    #[test]
    fn removing_large_dependency_releases_retained_inputs() {
        let session = ProjectCompileSession::default();
        let run = |fs: &MemoryPackageFs| {
            let app = session
                .compile(fs, Path::new("app"), |path| path.display().to_string())
                .unwrap();
            assert!(app.fretb().is_some(), "{:?}", app.diagnostics);
            session
                .idle
                .lock()
                .unwrap()
                .iter()
                .map(|state| state.db.graph_input_bytes())
                .sum::<usize>()
        };
        let mut fs = MemoryPackageFs::new();
        let manifest =
            "[package]\nname='app'\nrole='app'\nversion='1.0.0'\nentry='src/main.fret'\n";
        fs.insert_text(
            "app/fret.toml",
            format!("{manifest}[dependencies]\nlarge={{path='../large'}}"),
        );
        fs.insert_text(
            "app/src/main.fret",
            "@fret(1)\nimport { Widget } from \"large\"\nexport component App() { Widget() }",
        );
        fs.insert_text("large/fret.toml", "[package]\nname='large'\nrole='library'\nversion='1.0.0'\n[exports]\n'.'='src/widget.fret'\n[assets]\ninclude=['assets/*.ogg']");
        fs.insert_text(
            "large/src/widget.fret",
            "@fret(1)\nexport component Widget() { row }",
        );
        let mut asset = b"OggS".to_vec();
        asset.resize(5 * 1024 * 1024, 0);
        let size = asset.len();
        fs.insert_bytes("large/assets/sound.ogg", asset);
        assert!(run(&fs) > size);
        fs.insert_text("app/fret.toml", manifest);
        let source = "@fret(1)\nexport component App() { row }";
        fs.insert_text("app/src/main.fret", source);
        assert_eq!(run(&fs), 0);
        assert_eq!(run(&fs), source.len());
    }

    #[test]
    fn session_rechecks_admission_lints_options_and_source_identity() {
        use crate::sandbox::SourceBudget;
        use std::cell::RefCell;
        fn send_sync<T: Send + Sync>() {}
        send_sync::<ProjectCompileSession>();
        send_sync::<EmbeddedPackages>();
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "app/fret.toml",
            "[package]\nname='app'\nversion='1.0.0'\nrole='app'\nentry='src/main.fret'\n",
        );
        fs.insert_text(
            "app/src/main.fret",
            "@fret(1)\nimport { Widget } from \"./widget.fret\"\nexport component Main() { row }",
        );
        fs.insert_text(
            "app/src/widget.fret",
            "@fret(1)\nexport component Widget() { row }",
        );
        let session = ProjectCompileSession::default();
        let run = |budget: Option<&RefCell<SourceBudget>>, options, prefix: &str| {
            session
                .compile_with_options(
                    &fs,
                    Path::new("app"),
                    |path| format!("{prefix}/{}", path.display()),
                    budget,
                    options,
                )
                .unwrap()
        };
        let base = || run(None, CompileOptions::default(), "base");
        let first = base();
        assert!(first.fretb().is_some(), "{:?}", first.diagnostics);
        let deny = run(
            None,
            CompileOptions::default()
                .with_lint_overrides(vec![("unused_import".into(), LintLevel::Deny)]),
            "base",
        );
        assert!(
            deny.fretb().is_none() && deny.diagnostics.iter().any(|d| d.code == "unused_import"),
            "{:?}",
            deny.diagnostics
        );
        let allowed = run(
            None,
            CompileOptions::default()
                .with_lint_overrides(vec![("unused_import".into(), LintLevel::Allow)]),
            "base",
        );
        assert!(
            !allowed
                .diagnostics
                .iter()
                .any(|d| d.code == "unused_import")
        );
        assert_eq!(first.fretb(), allowed.fretb());

        let mut strict = CompileOptions::default();
        strict.mount_profile.max_app_bundle_bytes = 1;
        assert!(run(None, strict, "base").fretb().is_none());
        let budget = RefCell::new(SourceBudget::default());
        assert!(budget.borrow_mut().admit("previous", 64 * 1024 * 1024));
        let denied = run(Some(&budget), CompileOptions::default(), "base");
        assert!(denied.fretb().is_none());
        assert_eq!(budget.borrow().error().unwrap().code, "E074_SANDBOX_SOURCE");
        let renamed = run(None, CompileOptions::default(), "renamed");
        assert!(
            renamed
                .sources
                .values()
                .all(|s| s.uri().starts_with("renamed/"))
        );
        assert_eq!(first.fretb(), renamed.fretb());
        assert_eq!(first.diagnostics, base().diagnostics);
    }

    #[test]
    fn many_diagnostics_reuse_the_compiler_source_snapshot() {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "app/fret.toml",
            "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
        );
        let mut text = String::from("@fret(1)\nexport component Main() {\n");
        for _ in 0..128 {
            text.push_str("frame(min_w: 1px)\n");
        }
        text.push_str("}\n");
        fs.insert_text("app/src/main.fret", &text);
        let file_visits = std::cell::Cell::new(0);
        let project = compile_project(&fs, Path::new("app"), |path| {
            if path.ends_with("main.fret") {
                file_visits.set(file_visits.get() + 1);
            }
            path.display().to_string()
        })
        .unwrap();
        assert!(project.diagnostics.len() >= 64, "{:?}", project.diagnostics);
        assert_eq!(file_visits.get(), 1);
        assert!(project.diagnostics.iter().all(|diagnostic| {
            diagnostic
                .to_string()
                .lines()
                .any(|line| line == "frame(min_w: 1px)")
        }));
    }

    #[test]
    fn manifest_app_accepts_registered_extension_tags() {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "app/fret.toml",
            "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
        );
        fs.insert_text(
            "app/src/main.fret",
            "@fret(1)\nexport component Main() { data_grid() }\n",
        );
        let project =
            compile_project(&fs, Path::new("app"), |path| path.display().to_string()).unwrap();
        assert!(project.bundle().is_some(), "{:?}", project.diagnostics);
        let mut damaged = project;
        damaged.sources.clear();
        let diagnostics =
            crate::sandbox::preflight_project(&damaged, &[], &fret_data::SandboxPolicy::default());
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("projection provenance")),
            "{diagnostics:?}"
        );
    }
    use crate::catalog::ProjectCatalog;

    const PACKAGE: &str = "[package]\nname = 'widgets'\nversion = '1.0.0'\nrole = 'library'\n";

    #[test]
    fn workspace_manifest_rejects_semantic_lint_errors() {
        let error = read_workspace_manifest(
            "[workspace]\nmembers = ['widgets']\n[workspace.lints]\nE410 = 'allow'\n",
        )
        .unwrap_err();
        assert!(error.starts_with("E608:"), "{error}");
        assert!(error.contains("E410"), "{error}");
    }

    #[test]
    fn package_only_manifests_can_inherit_lints_from_a_workspace() {
        let workspace = read_workspace_manifest(
            "[workspace]\nmembers = ['widgets']\n[workspace.lints]\nunused_dependency = 'deny'\n",
        )
        .unwrap()
        .unwrap();
        let inherited = format!("{PACKAGE}[lints]\nworkspace = true\n");
        assert!(read_workspace_manifest(&inherited).unwrap().is_none());
        let package = read_manifest_with_workspace(&inherited, Some(&workspace)).unwrap();
        assert_eq!(package.lints(), &workspace.lints);
        assert!(read_workspace_manifest(PACKAGE).unwrap().is_none());
        assert_eq!(read_manifest(PACKAGE).unwrap().name(), "widgets");
    }

    #[test]
    fn nearest_workspace_retains_its_directory_and_manifest_error() {
        let outer = Path::new("outer");
        let inner = outer.join("inner");
        let package = inner.join("widgets");
        let inner_manifest = inner.join(MANIFEST_FILENAME);
        let outer_manifest = outer.join(MANIFEST_FILENAME);
        let package_manifest = package.join(MANIFEST_FILENAME);
        let lookup = |source: &str| {
            enclosing_workspace(&package, Some(outer), |path| {
                if path == inner_manifest {
                    Some(source.to_owned())
                } else if path == outer_manifest {
                    Some("[workspace]\nmembers = ['inner']\n".into())
                } else if path == package_manifest {
                    Some(format!("{PACKAGE}[lints]\nworkspace = true\n"))
                } else {
                    None
                }
            })
            .unwrap()
        };

        let (directory, valid) = lookup("[workspace]\nmembers = ['widgets']\n");
        assert_eq!(directory, inner);
        assert_eq!(valid.unwrap().members, ["widgets"]);

        let invalid = "[workspace]\nmembers = ['widgets']\n[workspace.lints]\nE410 = 'allow'\n";
        let (directory, result) = lookup(invalid);
        assert_eq!(directory, inner);
        assert_eq!(
            result.unwrap_err(),
            format!(
                "{}: {}",
                inner_manifest.display(),
                read_workspace_manifest(invalid).unwrap_err()
            )
        );

        let (directory, valid) = lookup(PACKAGE);
        assert_eq!(directory, outer);
        assert_eq!(valid.unwrap().members, ["inner"]);
    }

    #[test]
    fn repeated_inspections_use_the_compiled_project_image() {
        let mut files = MemoryPackageFs::new();
        let entry = "app/src/main.fret";
        files.insert_text(
            "app/fret.toml",
            "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
        );
        let original = "@fret(1)\nexport component Main() { text &label(\"Original\") }\n";
        files.insert_text(entry, original);
        let compile = |files: &MemoryPackageFs| {
            compile_project(files, Path::new("app"), |path| path.display().to_string()).unwrap()
        };
        let before = PROJECT_COMPILATIONS.get();
        let mut project = compile(&files);
        // The adapter can use the captured source locations after the manifest is gone.
        assert!(project.files.remove("app/fret.toml").is_some());
        files.insert_text(entry, "@fret(1)\nexport component Edited() { col() }\n");
        let first = project.checked_module().unwrap().unwrap();
        assert!(first.is_entry_template("Main"));
        assert_eq!(first.fretb_bytes(), project.fretb());
        assert!(first.manifest("Main").unwrap().templates()[0].span().start > 0);
        let mut tree = fret_core::UiTree::new();
        let mut store = fret_data::DataStore::new();
        let mount = first
            .mount(&mut tree, &mut store, "Main", Default::default())
            .unwrap();
        let label = mount.named_node("label").unwrap();
        assert_eq!(tree.text_content(label).unwrap().as_str(), "Original");
        for _ in 0..3 {
            let repeated = project.checked_module().unwrap().unwrap();
            assert!(Arc::ptr_eq(&first, &repeated));
        }
        assert_eq!(PROJECT_COMPILATIONS.get() - before, 1);
        let edited = compile(&files).checked_module().unwrap().unwrap();
        assert!(edited.is_entry_template("Edited"));
        assert_eq!(PROJECT_COMPILATIONS.get() - before, 2);
    }

    #[test]
    fn compiled_project_keeps_same_named_globals_in_their_declaring_modules() {
        let mut files = MemoryPackageFs::new();
        files.insert_text(
            "app/fret.toml",
            "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
        );
        files.insert_text(
            "app/src/main.fret",
            r#"@fret(1)
import { Last } from "./z.fret"
import { First } from "./a.fret"
export component Main() { col { Last &last(); First &first() } }
"#,
        );
        for (file, component, count) in [("z", "Last", 17), ("a", "First", 3)] {
            files.insert_text(
                format!("app/src/{file}.fret"),
                format!(
                    "@fret(1)\nexport component {component}() {{ text(caption) }}\ncomputed caption: String = f\"{{count}}\"\nstate count: Int = {count}\n"
                ),
            );
        }
        let mut project = compile_project(&files, Path::new("./app"), |path| {
            path.display().to_string()
        })
        .unwrap();
        assert!(project.files.remove("app/fret.toml").is_some());
        let checked = project.checked_module().unwrap().unwrap();
        assert_eq!(checked.fretb_bytes(), project.fretb());
        let (mut tree, mut store) = (fret_core::UiTree::new(), fret_data::DataStore::new());
        let mut mount = checked
            .mount(&mut tree, &mut store, "Main", Default::default())
            .unwrap();
        let [last, first] = ["last", "first"].map(|name| mount.named_node(name).unwrap());
        let [last_count, first_count] =
            [last, first].map(|node| mount.module_local_path(&store, node, "count").unwrap());
        assert_ne!(last_count, first_count);
        assert_eq!(store.get(last_count), Some(&17_i64.into()));
        assert_eq!(store.get(first_count), Some(&3_i64.into()));
        assert!(store.set(last_count, 42_i64.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        for (node, expected) in [(last, "42"), (first, "3")] {
            let caption = mount.module_local_path(&store, node, "caption").unwrap();
            assert_eq!(store.get(caption), Some(&expected.into()));
            assert_eq!(tree.text_content(node).unwrap().as_str(), expected);
        }
    }

    #[test]
    fn absolute_project_includes_globals_from_an_exports_only_facade() {
        let root = std::env::current_dir().unwrap().join("virtual-project");
        assert!(root.is_absolute());
        let mut files = MemoryPackageFs::new();
        let slash = |path: &Path| {
            path.to_str()
                .map(|path| path.replace(std::path::MAIN_SEPARATOR, "/"))
        };
        let mut insert = |path: &str, text: &str| {
            files.insert_text(slash(&root.join(path)).unwrap(), text);
        };
        insert(
            MANIFEST_FILENAME,
            "[package]\nname = 'sample'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n\
             [exports]\n'./facade.fret' = 'facade.fret'\n",
        );
        insert(
            "main.fret",
            "@fret(1)\nstate count: Int = 3\ncomputed caption: String = f\"{count}\"\nexport component Main() { text &label(caption) }\n",
        );
        insert(
            "facade.fret",
            "@fret(1)\nstate count: Int = 17\ncomputed caption: String = f\"{count}\"\nexport component Facade() { text(caption) }\n",
        );

        let fs = ProjectFiles::new(
            |path: &Path| files.read_bytes(&slash(path)?),
            |path: &Path| files.list_dir(&slash(path)?),
            |_: &Path| false,
        );
        let project = compile_project(&fs, &root, |path| path.display().to_string()).unwrap();
        let module = project.checked_module().unwrap().unwrap();
        assert_eq!(module.fretb_bytes(), project.fretb());
        assert_eq!(project.source_file_ids().count(), 2);
        let (mut tree, mut store) = (fret_core::UiTree::new(), fret_data::DataStore::new());
        let mut mount = module
            .mount(&mut tree, &mut store, "Main", Default::default())
            .unwrap();
        let label = mount.named_node("label").unwrap();
        let count = mount.module_local_path(&store, label, "count").unwrap();
        let caption = mount.module_local_path(&store, label, "caption").unwrap();
        assert_eq!(store.get(count), Some(&3_i64.into()));
        assert!(store.set(count, 8_i64.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(store.get(caption), Some(&"8".into()));
        assert_eq!(tree.text_content(label).unwrap().as_str(), "8");
    }

    #[test]
    fn verified_image_rejects_metadata_from_another_compilation() {
        let mut files = MemoryPackageFs::new();
        files.insert_text(
            "app/fret.toml",
            "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n",
        );
        let mut compile = |source| {
            files.insert_text("app/main.fret", source);
            compile_project(&files, Path::new("app"), |path| path.display().to_string()).unwrap()
        };
        let first = compile("@fret(1)\nexport component Main() { text(\"First\") }\n");
        let second = compile("@fret(1)\nexport component Main() { text(\"Second\") }\n");
        assert_ne!(first.fretb(), second.fretb());
        assert!(first.checked_module().unwrap().is_some());
        assert!(second.checked_module().unwrap().is_some());
        let error = UiBlueprint::from_package_compilation(
            second
                .package_files()
                .map(|(name, bytes)| (name.clone(), bytes.clone())),
            ["app/main.fret"],
            first.bundle().unwrap(),
            &second.compiler_output,
        )
        .unwrap_err();
        assert_eq!(
            error.message,
            "verified bundle does not match the compiler output"
        );
    }

    #[test]
    fn host_image_extents_survive_catalog_and_project_snapshots() {
        use std::cell::{Cell, RefCell};

        let root = Path::new(std::path::MAIN_SEPARATOR_STR).join("workspace/app");
        let entry = "workspace/app/src/main.fret";
        let native = "workspace/app/assets/status.atlas.json/tile";
        let hosted = "workspace/app/assets/remote.atlas.json/tile";
        let source = r#"@fret(1)
export component Main() {
    col {
        image("status.atlas.json/tile")
        sprite(texture: asset("assets/scenes/../remote.atlas.json/tile"))
    }
}
"#;
        let mut files = MemoryPackageFs::new();
        files.insert_text(
            "workspace/app/fret.toml",
            "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[assets]\ninclude = ['assets/*.atlas.json']\n",
        );
        files.insert_text(entry, source);
        files.insert_text(
            "workspace/app/assets/status.atlas.json",
            r#"{"frames":{"tile":{"frame":{"x":0,"y":0,"w":8,"h":6}}},"meta":{"size":{"w":8,"h":6}}}"#,
        );
        let slash = |path: &Path| Some(path.to_str()?.replace('\\', "/"));
        let native_extent = Cell::new(None);
        let host_extent = Cell::new((12, 4));
        let consulted = RefCell::new(Vec::new());
        let fs = ProjectFiles::new(
            |path| files.read_bytes(&slash(path)?),
            |path| files.list_dir(&slash(path)?),
            |_| false,
        )
        .with_asset_image_extent(|path| {
            consulted.borrow_mut().push(path.to_owned());
            match slash(path)?.trim_start_matches('/') {
                path if path == hosted => Some(host_extent.get()),
                path if path == native => native_extent.get(),
                _ => None,
            }
        });
        let direct =
            fret_compiler::compile_package(&fs, "workspace/app", None, &CompileOptions::default());
        assert!(direct.diagnostics.is_empty(), "{:#?}", direct.diagnostics);
        consulted.borrow_mut().clear();
        let uri = |path: &Path| path.display().to_string();
        let project = compile_project(&fs, &root, uri).unwrap();
        assert!(project.diagnostics.is_empty(), "{:#?}", project.diagnostics);
        assert_eq!(project.fretb(), direct.fretb.as_deref());
        let anchor = root.ancestors().last().unwrap();
        assert_eq!(
            *consulted.borrow(),
            [anchor.join(native), anchor.join(hosted)]
        );
        assert_eq!(
            project.image_extents,
            BTreeMap::from([(hosted.into(), Some((12, 4))), (native.into(), None)])
        );
        assert!(
            !project
                .input_files()
                .any(|(path, _)| path == anchor.join(hosted))
        );
        let fingerprints: BTreeMap<_, _> = project.input_fingerprints().collect();
        assert!(fingerprints.contains_key(&anchor.join(hosted)));
        assert!(fingerprints.contains_key(&anchor.join(native)));

        let catalog = ProjectCatalog::default();
        let catalog_fs = catalog.package_files(&fs, &root);
        let with_catalog = compile_project(&catalog_fs, &root, uri).unwrap();
        assert!(
            with_catalog.diagnostics.is_empty(),
            "{:#?}",
            with_catalog.diagnostics
        );
        assert_eq!(with_catalog.fretb(), project.fretb());
        assert_eq!(with_catalog.input_digest(), project.input_digest());
        let checked = with_catalog.checked_module().unwrap().unwrap();
        assert_eq!(checked.fretb_bytes(), project.fretb());

        // The source overlay replays the old host extent even after the host changes.
        host_extent.set((13, 4));
        consulted.borrow_mut().clear();
        let replay = project
            .recompile_sources(&[(entry, source.into())])
            .unwrap();
        assert!(replay.diagnostics.is_empty(), "{:#?}", replay.diagnostics);
        assert_eq!(replay.fretb(), project.fretb());
        assert_eq!(replay.input_digest(), project.input_digest());
        assert!(consulted.borrow().is_empty());
        let changed = compile_project(&fs, &root, uri).unwrap();
        assert!(changed.diagnostics.is_empty(), "{:#?}", changed.diagnostics);
        assert!(changed.fretb().is_some());
        assert_ne!(changed.fretb(), project.fretb());
        assert_ne!(changed.input_digest(), project.input_digest());

        // A new host answer with the same dimensions leaves the bundle identical
        // but still changes the fingerprint of the consulted input.
        host_extent.set((12, 4));
        native_extent.set(Some((8, 6)));
        let now_hosted = compile_project(&fs, &root, uri).unwrap();
        assert!(
            now_hosted.diagnostics.is_empty(),
            "{:#?}",
            now_hosted.diagnostics
        );
        assert_eq!(now_hosted.fretb(), project.fretb());
        let now_hosted: BTreeMap<_, _> = now_hosted.input_fingerprints().collect();
        assert_ne!(
            now_hosted[&anchor.join(native)],
            fingerprints[&anchor.join(native)]
        );
        assert_eq!(
            now_hosted[&anchor.join(hosted)],
            fingerprints[&anchor.join(hosted)]
        );
    }

    #[test]
    fn compile_project_resolves_cross_module_related_spans_and_versions() {
        let mut files = MemoryPackageFs::new();
        files.insert_text(
            "app/fret.toml",
            "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
        );
        let child =
            "@fret(1)\nexport component Child() { frame as export part face: Skin<Paint> }\n";
        let main = "@fret(1)\nimport { Child } from \"./child.fret\"\nexport component Main() { Child() { override part face { w: 10dp } } }\n";
        files.insert_text("app/src/child.fret", child);
        files.insert_text("app/src/main.fret", main);

        let project = compile_project(&files, Path::new("app"), |path| {
            format!("logical://{}", path.to_string_lossy().replace('\\', "/"))
        })
        .unwrap();
        let error = project
            .diagnostics
            .iter()
            .find(|d| d.code == "E412")
            .unwrap_or_else(|| panic!("{:?}", project.diagnostics));
        assert_eq!(error.uri, "logical://app/src/main.fret");
        let [related] = error.related_spans.as_slice() else {
            panic!("{error:?}");
        };
        assert_eq!(related.uri, "logical://app/src/child.fret");
        let child_source = project
            .sources
            .get(Path::new("app/src/child.fret"))
            .unwrap();
        assert_eq!(
            error.related_span_version(related),
            Some(child_source.version())
        );
    }
}
