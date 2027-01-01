use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use fret_data::{
    BlueprintError, SourceStore,
    asset::{
        AssetBytes, AssetDirectory, AssetDiscovery, AssetLoader, AssetProvider, AssetStatus,
        AssetUri, CompositeAssetProvider, LoadOutcome, PackageRoots,
    },
    patch::CustomTagSpec,
};
use fret_tooling::{
    Source,
    catalog::{ProjectCatalog, discover_project_manifest},
    project::{
        CompileOptions, LintLevel, MemoryPackageFs, PackageManifest, ProjectCompilation,
        ProjectCompileSession, ProjectFiles, enclosing_workspace, normalize_contained_path,
        package_import, read_manifest_with_workspace,
    },
    registry_lock::FRET_LOCK_FILE,
};
use fret_ui_assets::{AssetKind, BuiltinAssetProvider};

use super::CliResult;

pub(super) mod builtin;
pub(crate) mod installed;

pub(super) fn load_blueprint(
    provider: &mut dyn AssetProvider,
    uri: &AssetUri,
    tags: &[CustomTagSpec],
) -> Result<LoadOutcome, BlueprintError> {
    AssetLoader::new(provider, &mut SourceStore::default())
        .with_custom_tags(tags)
        .load(uri)
}

#[derive(Debug, Default)]
pub(super) struct Sources {
    pub root: Option<PathBuf>,
    pub pinned_root: Option<PinnedDirectory>,
    pub packages: BTreeMap<String, PathBuf>,
    pub builtin: bool,
    pub catalog: Option<PathBuf>,
}

impl Sources {
    pub(super) fn project_root(&self) -> &Path {
        self.pinned_root
            .as_ref()
            .map(PinnedDirectory::path)
            .or(self.root.as_deref())
            .unwrap_or(Path::new("."))
    }

    pub fn resolve(&self, input: &Path) -> CliResult<(Files, PathBuf)> {
        self.resolve_with_recovery(input, false)
    }

    pub fn resolve_for_write(&self, input: &Path) -> CliResult<(Files, PathBuf)> {
        self.resolve_with_recovery(input, true)
    }

    pub(super) fn input_path(&self, input: &Path) -> io::Result<PathBuf> {
        if !package_path(input)
            && !input.is_absolute()
            && let Some(root) = self
                .pinned_root
                .as_ref()
                .map(PinnedDirectory::path)
                .or(self.root.as_deref())
        {
            let rooted = root.join(input);
            if rooted.try_exists()? || !input.try_exists()? {
                return Ok(rooted);
            }
        }
        Ok(input.to_owned())
    }

    fn resolve_with_recovery(&self, input: &Path, recover: bool) -> CliResult<(Files, PathBuf)> {
        let configured_root = self
            .pinned_root
            .as_ref()
            .map(PinnedDirectory::path)
            .or(self.root.as_deref());
        if let Some(root) = &self.pinned_root {
            root.verify()?;
        }
        let mut path = self.input_path(input)?;
        let starting_dir = if package_path(input) {
            std::path::absolute(configured_root.unwrap_or(Path::new(".")))?
        } else if path.is_dir() {
            std::path::absolute(&path)?
        } else {
            std::path::absolute(
                path.parent()
                    .filter(|dir| !dir.as_os_str().is_empty())
                    .unwrap_or(Path::new(".")),
            )?
        };
        let ceiling = configured_root.map(std::path::absolute).transpose()?;
        let manifest = discover_project_manifest(&starting_dir, |dir| {
            if ceiling.as_ref().is_some_and(|root| !dir.starts_with(root)) {
                return Ok(Vec::new());
            }
            fs::read_dir(dir)?
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect()
        })?;
        let manifest = if path.extension().is_some_and(|ext| ext == "fret")
            && let Some(candidate) = &manifest
            && workspace_only(candidate)?
        {
            None
        } else {
            manifest
        };
        let package = manifest.as_deref().and_then(Path::parent);
        let root = configured_root.or(package).unwrap_or_else(|| {
            starting_dir
                .ancestors()
                .find(|dir| dir.join(FRET_LOCK_FILE).is_file())
                .unwrap_or(&starting_dir)
        });
        let root = if let Some(pinned) = &self.pinned_root {
            DiskRoot::pinned(pinned.clone())
        } else {
            DiskRoot::new(root)?
        };
        if recover {
            crate::transaction::recover(&root.directory)?;
        }
        let lock = crate::add::read_lock(&root.directory)?;
        let mut packages: BTreeMap<_, _> =
            crate::add::package_roots_from_lock(&root.directory, lock.as_deref())?
                .into_iter()
                .map(|(package, directory)| (package, DiskRoot::pinned(directory)))
                .collect();
        for (package, dir) in &self.packages {
            packages.insert(package.clone(), DiskRoot::new(dir)?);
        }
        let mut roots = PackageRoots::new();
        for (package, base) in &packages {
            roots.insert(package)?;
            if let Ok(relative) = base.directory.path().strip_prefix(root.directory.path())
                && let Ok(name) = logical_name(relative)
                && !name.is_empty()
            {
                roots.set_package_directory(package, &name)?;
            }
        }
        root.directory.verify()?;
        let target = package_path(input)
            .then(|| logical_name(input))
            .transpose()?;
        let target_package = target.as_deref().and_then(package_import);
        let target_id = target_package.as_ref().map(|(id, _)| *id);
        let target_root = target_id.and_then(|id| packages.get(id));
        let embedded = (target_id.is_some() && target_root.is_none() && self.builtin)
            .then(|| builtin::packages(Path::new("registry")))
            .transpose()?;
        let manifest = if let Some(base) = target_root {
            if recover {
                crate::transaction::recover(&base.directory)?;
            }
            let root = base.directory.path();
            discover_project_manifest(root, |path| {
                if path != root {
                    return Ok(Vec::new());
                }
                fs::read_dir(path)?
                    .map(|entry| entry.map(|entry| entry.file_name()))
                    .collect()
            })?
        } else if let Some(id) = target_id {
            let path = Path::new("registry").join(id).join("fret.toml");
            embedded
                .as_ref()
                .and_then(|assets| assets.uri(&path))
                .map(|_| path)
        } else {
            manifest
        };
        let catalog_root = manifest.as_deref().and_then(Path::parent);
        let mut catalog_manifest = None;
        let mut read_catalog = |path: &Path| {
            root.directory.verify()?;
            let bytes = if self.catalog.as_deref() == Some(path) {
                if let Some(pinned) = &self.pinned_root {
                    read_source(pinned.path(), path)?
                } else {
                    let explicit = dunce::canonicalize(path)?;
                    read_source(explicit.parent().unwrap_or(Path::new(".")), &explicit)?
                }
            } else if let Some(embedded) = &embedded {
                embedded.read(path).ok_or(io::ErrorKind::NotFound)?
            } else {
                if let Some(pinned) = &self.pinned_root
                    && !dunce::canonicalize(path)?.starts_with(pinned.path())
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "catalog escapes the workspace",
                    ));
                }
                let base = dunce::canonicalize(catalog_root.ok_or(io::ErrorKind::NotFound)?)?;
                read_source(&base, path)?
            };
            root.directory.verify()?;
            if manifest.as_deref() == Some(path) {
                catalog_manifest = Some((path.to_owned(), fret_tooling::sha256(&bytes)));
            }
            String::from_utf8(bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        };
        if let Some((id, key)) = target_package
            && key == "."
        {
            let manifest_path = manifest
                .as_deref()
                .ok_or_else(|| format!("{id}: missing fret.toml"))?;
            let source = read_catalog(manifest_path)?;
            let package = read_package_manifest(
                &source,
                &root.directory,
                target_root.map(|base| &base.directory),
                self.pinned_root.is_some(),
            )?;
            let entry = package
                .exports()
                .get(".")
                .map(String::as_str)
                .or(package.entry())
                .ok_or_else(|| format!("{id}: no package entry or public facade"))?;
            path = PathBuf::from(format!("{id}/{entry}"));
        }
        let catalog =
            ProjectCatalog::load(manifest.as_deref(), self.catalog.as_deref(), read_catalog)?;
        let files = Files {
            session: ProjectCompileSession::default(),
            build_inputs: None,
            root,
            packages,
            roots,
            builtin: self.builtin,
            catalog,
            manifest,
            catalog_manifest,
            lock,
            confined: self.pinned_root.is_some(),
        };
        Ok((files, path))
    }
}

// A workspace coordinates packages but cannot own a loose entry. Leave malformed
// manifests to the regular catalog and compiler diagnostics.
fn workspace_only(path: &Path) -> io::Result<bool> {
    let parent = dunce::canonicalize(path.parent().ok_or(io::ErrorKind::NotFound)?)?;
    let bytes = read_source(&parent, path)?;
    Ok(std::str::from_utf8(&bytes)
        .ok()
        .and_then(|source| toml::from_str::<toml::Table>(source).ok())
        .is_some_and(|table| table.contains_key("workspace") && !table.contains_key("package")))
}

pub(super) struct Files {
    build_inputs: Option<RefCell<BTreeSet<PathBuf>>>,
    session: ProjectCompileSession,
    root: DiskRoot,
    packages: BTreeMap<String, DiskRoot>,
    roots: PackageRoots,
    builtin: bool,
    catalog: ProjectCatalog,
    manifest: Option<PathBuf>,
    catalog_manifest: Option<(PathBuf, String)>,
    lock: Option<Vec<u8>>,
    confined: bool,
}

struct DiskRoot {
    logical: PathBuf,
    directory: PinnedDirectory,
}

impl DiskRoot {
    fn new(path: &Path) -> CliResult<Self> {
        Ok(Self {
            logical: std::path::absolute(path)?,
            directory: PinnedDirectory::new(path)?,
        })
    }

    fn pinned(directory: PinnedDirectory) -> Self {
        Self {
            logical: directory.path().to_owned(),
            directory,
        }
    }

    fn relative<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        path.strip_prefix(&self.logical)
            .or_else(|_| path.strip_prefix(self.directory.path()))
            .ok()
            .filter(|relative| {
                !relative
                    .components()
                    .any(|part| part == Component::ParentDir)
            })
    }
}

#[derive(Clone, Debug)]
pub(super) struct PinnedDirectory {
    path: PathBuf,
    #[cfg(unix)]
    identity: (u64, u64),
    #[cfg(windows)]
    creation_time: u64,
}

impl PinnedDirectory {
    pub fn new(path: &Path) -> CliResult<Self> {
        let path = directory(path)?;
        let metadata = path.symlink_metadata()?;
        #[cfg(windows)]
        use std::os::windows::fs::MetadataExt as _;
        let directory = Self {
            path,
            #[cfg(unix)]
            identity: directory_identity(&metadata),
            #[cfg(windows)]
            creation_time: metadata.creation_time(),
        };
        directory.verify()?;
        Ok(directory)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn verify(&self) -> io::Result<()> {
        let matches = || -> io::Result<bool> {
            Ok(dunce::canonicalize(&self.path)? == self.path
                && self.matches(&self.path.symlink_metadata()?))
        };
        if matches().unwrap_or(false) {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("pinned directory changed: {}", self.path.display()),
            ))
        }
    }

    pub fn matches(&self, metadata: &Metadata) -> bool {
        #[cfg(unix)]
        if self.identity != directory_identity(metadata) {
            return false;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const REPARSE_POINT: u32 = 0x400;
            if metadata.file_attributes() & REPARSE_POINT != 0
                || metadata.creation_time() != self.creation_time
            {
                return false;
            }
        }
        metadata.is_dir()
    }
}

#[cfg(unix)]
fn directory_identity(metadata: &Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt as _;
    (metadata.dev(), metadata.ino())
}

// Path dependencies inside a mounted library are relative to its original
// checkout. Resolve explicitly mounted siblings in the virtual package tree.
fn rewrite_mounted_manifest(
    owner_id: &str,
    bytes: Vec<u8>,
    mounted: impl Fn(&str) -> bool,
) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return bytes;
    };
    let Ok(mut manifest) = toml::from_str::<toml::Table>(text) else {
        return bytes;
    };
    let mut changed = false;
    if let Some(dependencies) = manifest
        .get_mut("dependencies")
        .and_then(toml::Value::as_table_mut)
    {
        for (id, dependency) in dependencies {
            if id == owner_id {
                continue;
            }
            if mounted(id)
                && let Some(spec) = dependency.as_table_mut()
                && spec
                    .get("path")
                    .and_then(toml::Value::as_str)
                    .is_some_and(|raw| {
                        !raw.is_empty()
                            && !Path::new(raw).is_absolute()
                            && !raw.starts_with(['/', '\\'])
                    })
            {
                let mut from = owner_id.split('/').peekable();
                let mut to = id.split('/').peekable();
                while from.peek().is_some() && from.peek() == to.peek() {
                    from.next();
                    to.next();
                }
                let relative = "../".repeat(from.count()) + &to.collect::<Vec<_>>().join("/");
                spec.insert("path".into(), relative.into());
                changed = true;
            }
        }
    }
    if !changed {
        return bytes;
    }
    toml::to_string(&manifest)
        .map(String::into_bytes)
        .unwrap_or(bytes)
}

impl Files {
    pub(super) fn set_lint_overrides(&mut self, flags: &[(String, LintLevel)]) {
        self.session = ProjectCompileSession::default().with_lint_overrides(flags.to_vec());
    }

    pub(super) fn lint_overrides(&self) -> &[(String, LintLevel)] {
        self.session.lint_overrides()
    }

    pub(super) fn record_build_inputs(&mut self) {
        let mut paths = BTreeSet::new();
        paths.extend(self.catalog.path().map(Path::to_owned));
        if self.lock.is_some() {
            paths.insert(self.root().join(FRET_LOCK_FILE));
        }
        self.build_inputs = Some(RefCell::new(paths));
    }

    pub(super) fn into_build_inputs(self) -> BTreeSet<PathBuf> {
        self.build_inputs
            .map(RefCell::into_inner)
            .unwrap_or_default()
    }

    pub(super) fn enable_builtin_fallback(&mut self) {
        self.builtin = true;
    }

    /// Standalone documents need a dependency table when other packages are mounted.
    pub(super) fn has_standalone_dependencies(&self, entry: &AssetUri) -> bool {
        self.builtin
            || self
                .packages
                .keys()
                .any(|id| Some(id.as_str()) != entry.package_id())
    }

    /// Mount the provider scope as the source root and resolve resources next to the entry.
    /// Only the source namespace gains a synthetic src/ prefix. Logical URIs and
    /// dependency paths always refer to the provider's original files.
    pub(super) fn compile_standalone(
        &self,
        entry: &AssetUri,
        provider: &mut dyn AssetProvider,
        options: CompileOptions,
    ) -> CliResult<ProjectCompilation> {
        let directory = AssetDirectory::of(entry).ok_or("expected a file entry")?;
        let filename = entry.rel_path();
        let root = Path::new("standalone");
        let source_root = root.join("src");
        let scope = Path::new(entry.package_id().unwrap_or_default());
        let logical = |path: &Path, listing: bool| -> Option<String> {
            if (listing || path.extension().is_some_and(|ext| ext == "fret"))
                && let Ok(relative) = path.strip_prefix(&source_root)
            {
                logical_name(&scope.join(relative)).ok()
            } else if let Ok(relative) = path.strip_prefix(root) {
                logical_name(&Path::new(directory.as_str()).join(relative)).ok()
            } else if path.to_str()?.starts_with('@') {
                logical_name(path).ok()
            } else {
                None
            }
        };
        let embedded = self
            .builtin
            .then(|| builtin::packages(Path::new("")))
            .transpose()?;
        let mounted = |id: &str| {
            self.packages.contains_key(id)
                || embedded
                    .as_ref()
                    .is_some_and(|assets| assets.uri(&Path::new(id).join("fret.toml")).is_some())
        };
        let provider = RefCell::new(provider);
        let read = |name: &str| -> Option<Vec<u8>> {
            let uri = AssetUri::new(name).ok()?;
            if let Some(package) = uri.package_id()
                && !self.packages.contains_key(package)
            {
                return embedded.as_ref()?.read(Path::new(name));
            }
            let AssetStatus::Ready { bytes, .. } = provider.borrow_mut().fetch(name) else {
                return None;
            };
            if let Some(inputs) = &self.build_inputs
                && let Some(path) = self.disk_path(&uri)
            {
                inputs.borrow_mut().insert(path);
            }
            let bytes = bytes.as_ref().to_vec();
            if let Some(id) = uri.package_id()
                && uri.rel_path() == "fret.toml"
            {
                return Some(rewrite_mounted_manifest(id, bytes, mounted));
            }
            Some(bytes)
        };
        // A loose document has no authored dependency table. Discover package imports
        // across its local modules, keeping those exact bytes for the compiler.
        let mut modules = BTreeMap::new();
        let mut dependencies = toml::Table::new();
        if self.has_standalone_dependencies(entry) {
            let mut pending = vec![filename.to_owned()];
            while let Some(relative) = pending.pop() {
                let path = source_root.join(&relative);
                if modules.contains_key(&path) {
                    continue;
                }
                let Some(name) = logical(&path, false) else {
                    continue;
                };
                let Some(bytes) = read(&name) else {
                    continue;
                };
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    let index = fret_tooling::semantic::DocumentIndex::new(name, text);
                    for import in index.imports() {
                        if import.path().starts_with("./") || import.path().starts_with("../") {
                            let dir = relative.rsplit_once('/').map_or("", |(dir, _)| dir);
                            if let Ok(next) = normalize_contained_path(
                                &MemoryPackageFs::new(),
                                "",
                                dir,
                                import.path(),
                            ) {
                                pending.push(next);
                            }
                        } else if let Some((package, _)) = package_import(import.path())
                            && mounted(package)
                        {
                            dependencies.insert(package.to_owned(), "*".into());
                        }
                    }
                }
                modules.insert(path, bytes);
            }
        }
        let manifest = format!(
            "[package]\nname='standalone'\nversion='0.1.0'\nrole='app'\nentry={}\n[dependencies]\n{}",
            toml::Value::String(format!("src/{filename}")),
            toml::to_string(&dependencies)?
        );
        let fs = ProjectFiles::new(
            |path| {
                if path == root.join("fret.toml") {
                    return Some(manifest.as_bytes().to_vec());
                }
                modules
                    .get(path)
                    .cloned()
                    .or_else(|| read(&logical(path, false)?))
            },
            |path| {
                if path == root {
                    return Some(vec!["src".into(), "fret.toml".into()]);
                }
                let name = logical(path, true)?;
                let mut provider = provider.borrow_mut();
                let dir = AssetDirectory::new(provider.package_roots(), &name).ok()?;
                match provider.discover(&dir) {
                    AssetDiscovery::Entries(entries) => Some(entries),
                    _ => None,
                }
            },
            |path| {
                logical(path, false)
                    .and_then(|name| AssetUri::new(&name).ok())
                    .and_then(|uri| self.disk_path(&uri))
                    .is_some_and(|path| {
                        dunce::canonicalize(&path).is_ok_and(|target| target != path)
                    })
            },
        );
        self.session
            .compile_with_options(
                &self.catalog.package_files(&fs, root),
                root,
                |path| logical(path, false).unwrap_or_else(|| path.display().to_string()),
                None,
                options,
            )
            .ok_or_else(|| "could not compile standalone entry".into())
    }

    pub(super) fn package_manifest(
        &self,
        package: &str,
        source: &str,
    ) -> Result<PackageManifest, String> {
        read_package_manifest(
            source,
            self.pinned_root(),
            self.packages.get(package).map(|base| &base.directory),
            self.confined,
        )
    }

    pub(super) fn manifest_path(&self) -> Option<&Path> {
        self.manifest.as_deref()
    }

    pub(super) fn catalog(&self) -> &ProjectCatalog {
        &self.catalog
    }

    pub(super) fn catalog_identity(&self) -> (Option<&Path>, Option<&str>) {
        (self.catalog.path(), self.catalog.digest())
    }

    pub(super) fn resolution_digest(&self) -> String {
        let mut inputs = vec![fret_tooling::sha256(
            self.root().as_os_str().as_encoded_bytes(),
        )];
        if let Some(lock) = &self.lock {
            inputs.push(fret_tooling::sha256(lock));
        }
        if let Some((path, digest)) = &self.catalog_manifest {
            inputs.push(fret_tooling::sha256(path.as_os_str().as_encoded_bytes()));
            inputs.push(digest.clone());
        }
        if let (Some(path), Some(digest)) = self.catalog_identity() {
            inputs.push(fret_tooling::sha256(path.as_os_str().as_encoded_bytes()));
            inputs.push(digest.to_owned());
        }
        fret_tooling::sha256(inputs.concat().as_bytes())
    }

    pub(super) fn compile_entry(&self, uri: &AssetUri) -> CliResult<Option<ProjectCompilation>> {
        self.compile_target(std::slice::from_ref(uri), &BTreeMap::new())
    }

    pub(super) fn compile_target(
        &self,
        uris: &[AssetUri],
        overlay: &BTreeMap<String, Source>,
    ) -> CliResult<Option<ProjectCompilation>> {
        self.compile_target_with_budget(uris, overlay, None)
    }

    pub(super) fn compile_target_with_budget(
        &self,
        uris: &[AssetUri],
        overlay: &BTreeMap<String, Source>,
        budget: Option<&RefCell<fret_tooling::sandbox::SourceBudget>>,
    ) -> CliResult<Option<ProjectCompilation>> {
        let edit = |uri: &AssetUri| Some(overlay.get(uri.as_str())?.text().as_bytes().to_vec());
        if let [uri] = uris
            && let Some(id) = uri.package_id()
            && self.builtin
            && !self.packages.contains_key(id)
        {
            return builtin::packages(Path::new("registry"))?
                .compile_entry_in(&self.session, uri, edit, budget)
                .map_err(Into::into);
        }
        let package = match uris {
            [uri] if uri.package_id().is_some() => self
                .packages
                .get(uri.package_id().unwrap())
                .map(|base| base.directory.path().to_owned())
                .filter(|root| root.join("fret.toml").is_file()),
            _ => self
                .manifest
                .as_deref()
                .and_then(Path::parent)
                .map(dunce::canonicalize)
                .transpose()?,
        };
        Ok(package
            .as_deref()
            .and_then(|root| self.compile_at(root, edit, budget)))
    }

    fn compile_at(
        &self,
        package: &Path,
        overlay: impl Fn(&AssetUri) -> Option<Vec<u8>>,
        budget: Option<&RefCell<fret_tooling::sandbox::SourceBudget>>,
    ) -> Option<ProjectCompilation> {
        if self.confined {
            self.pinned_root().verify().ok()?;
        }
        if let Some(lock) = &self.lock {
            let projections = fret_tooling::registry_lock::read_projection_hashes(lock).ok()?;
            if let Some((id, _)) = self.packages.iter().find(|(id, directory)| {
                projections.contains_key(*id) && directory.directory.path() == package
            }) {
                let compiled = installed::compile_with_overlay(
                    &self.session,
                    id,
                    self.packages
                        .iter()
                        .map(|(name, directory)| (name.as_str(), &directory.directory)),
                    None,
                    |name| self.roots.resolve(name).ok().as_ref().and_then(&overlay),
                    budget,
                )?;
                if let Some(inputs) = &self.build_inputs {
                    for (path, _) in compiled.input_files() {
                        let uri = AssetUri::new(&format!("@{}", logical_name(&path).ok()?)).ok()?;
                        inputs.borrow_mut().insert(self.disk_path(&uri)?);
                    }
                }
                return Some(compiled);
            }
        }
        let parent = package.parent()?;
        let embedded = self
            .builtin
            .then(|| builtin::packages(parent))
            .transpose()
            .ok()?;
        let resolve_disk = |path: &Path| {
            self.packages
                .iter()
                .find_map(|(id, package)| {
                    let suffix = path.strip_prefix(parent.join(id)).ok()?;
                    Some((Some(id.as_str()), package.directory.path().join(suffix)))
                })
                .unwrap_or_else(|| (None, path.to_owned()))
        };
        let inside = |path: &Path| !self.confined || path.starts_with(self.root());
        let escapes = |path: &Path| {
            if !inside(path) {
                // The compiler also probes ancestor directories while finding the workspace.
                return !self.root().starts_with(path);
            }
            dunce::canonicalize(path).is_ok_and(|resolved| resolved != path)
        };
        let origins = RefCell::new(BTreeMap::new());
        let embedded_uris = RefCell::new(BTreeMap::new());
        let fs = ProjectFiles::new(
            |path: &Path| {
                let (mounted_id, physical) = resolve_disk(path);
                let disk = (inside(&physical) && !escapes(&physical))
                    .then(|| {
                        self.project_uri(&physical)
                            .ok()
                            .as_ref()
                            .and_then(&overlay)
                            .or_else(|| {
                                let base = if self.confined {
                                    self.root()
                                } else {
                                    physical.parent()?
                                };
                                read_source(base, &physical).ok()
                            })
                    })
                    .flatten()
                    .map(|bytes| {
                        if let Some(owner_id) = mounted_id
                            && path == parent.join(owner_id).join("fret.toml")
                        {
                            rewrite_mounted_manifest(owner_id, bytes, |id| {
                                self.packages.contains_key(id)
                                    || embedded.as_ref().is_some_and(|assets| {
                                        assets.uri(&parent.join(id).join("fret.toml")).is_some()
                                    })
                            })
                        } else {
                            bytes
                        }
                    });
                if let Some(bytes) = disk {
                    if let Some(inputs) = &self.build_inputs {
                        inputs.borrow_mut().insert(physical.clone());
                    }
                    origins
                        .borrow_mut()
                        .insert(path.to_owned(), disk_origin(&physical));
                    return Some(bytes);
                }
                let embedded = embedded.as_ref()?;
                let uri = embedded.uri(path)?;
                origins
                    .borrow_mut()
                    .insert(path.to_owned(), embedded.origin(path)?.to_owned());
                embedded_uris
                    .borrow_mut()
                    .insert(path.to_owned(), uri.clone());
                overlay(uri).or_else(|| embedded.read(path))
            },
            |path: &Path| {
                let (_, physical) = resolve_disk(path);
                if inside(&physical)
                    && !escapes(&physical)
                    && let Ok(entries) = fs::read_dir(physical)
                {
                    return Some(
                        entries
                            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                            .collect(),
                    );
                }
                Some(embedded.as_ref()?.list(path).cloned().collect())
            },
            |path: &Path| {
                escapes(&resolve_disk(path).1)
                    && embedded.as_ref().is_none_or(|assets| {
                        assets.uri(path).is_none() && assets.list(path).next().is_none()
                    })
            },
        );
        let mut compilation = self.session.compile_with_options(
            &self.catalog.package_files(&fs, package),
            package,
            |path| {
                embedded_uris.borrow().get(path).map_or_else(
                    || {
                        let (_, physical) = resolve_disk(path);
                        self.project_uri(&physical)
                            .map_or_else(|_| physical.display().to_string(), |uri| uri.to_string())
                    },
                    ToString::to_string,
                )
            },
            budget,
            Default::default(),
        )?;
        compilation.set_input_origins(origins.into_inner());
        Some(compilation)
    }

    pub(super) fn fix_root(&self, uris: &[AssetUri]) -> &PinnedDirectory {
        if let [uri] = uris
            && let Some(directory) = uri.package_id().and_then(|id| self.packages.get(id))
        {
            return &directory.directory;
        }
        self.pinned_root()
    }

    pub(super) fn project_uris(&mut self, path: &Path) -> CliResult<(Vec<AssetUri>, bool)> {
        let project = !package_path(path) && path.is_dir();
        let paths = if project {
            let directory = self.project_directory(path)?;
            self.mount_builtin_registry(&directory)?;
            asset_files(&directory, "fret")?
        } else {
            vec![path.to_owned()]
        };
        let uris = paths
            .iter()
            .map(|path| self.project_uri(path))
            .collect::<CliResult<_>>()?;
        Ok((uris, project))
    }

    /// Gives a registry directory the package identity used by its palette and imports.
    fn mount_builtin_registry(&mut self, directory: &Path) -> CliResult<()> {
        if !self.builtin
            || self
                .packages
                .values()
                .any(|root| root.relative(directory).is_some())
        {
            return Ok(());
        }
        let package = match directory.file_name().and_then(|name| name.to_str()) {
            Some("fret-ui-app") => "@fret_ui/app",
            Some("fret-ui-studio") => "@fret_ui/studio",
            _ => return Ok(()),
        };
        if !self.packages.contains_key(package) {
            self.roots.insert(package)?;
            self.packages
                .insert(package.into(), DiskRoot::new(directory)?);
        }
        Ok(())
    }

    pub fn root(&self) -> &Path {
        self.pinned_root().path()
    }

    pub fn pinned_root(&self) -> &PinnedDirectory {
        &self.root.directory
    }

    pub fn disk_path(&self, uri: &AssetUri) -> Option<PathBuf> {
        let base = match uri.package_id() {
            Some(package) => self.packages.get(package)?,
            None if uri.scheme().is_none() => &self.root,
            None => return None,
        };
        Some(base.directory.path().join(uri.rel_path()))
    }

    pub fn provider(&self) -> CliResult<Box<dyn AssetProvider + '_>> {
        if self.builtin {
            Ok(Box::new(CompositeAssetProvider::new(
                FilesProvider(self),
                BuiltinAssetProvider::default(),
            )?))
        } else {
            Ok(Box::new(FilesProvider(self)))
        }
    }

    pub fn into_provider(self) -> CliResult<Box<dyn AssetProvider>> {
        if self.builtin {
            Ok(Box::new(CompositeAssetProvider::new(
                self,
                BuiltinAssetProvider::default(),
            )?))
        } else {
            Ok(Box::new(self))
        }
    }

    /// Project paths under explicitly mounted package directories have the same identity as package imports.
    pub fn project_uri(&self, path: &Path) -> CliResult<AssetUri> {
        if package_path(path) {
            return logical_uri(path);
        }
        let absolute = std::path::absolute(path)?;
        if let Some(package) = self.package_uri(&absolute) {
            return package;
        }
        let canonical = dunce::canonicalize(path).ok();
        if let Some(package) = canonical.as_deref().and_then(|path| self.package_uri(path)) {
            return package;
        }
        logical_uri(
            self.root
                .relative(&absolute)
                .or_else(|| self.root.relative(canonical.as_deref()?))
                .ok_or_else(|| format!("{} is outside --root", path.display()))?,
        )
    }

    fn project_directory(&self, path: &Path) -> CliResult<PathBuf> {
        let canonical = directory(path)?;
        if std::iter::once(&self.root)
            .chain(self.packages.values())
            .any(|root| canonical.starts_with(root.directory.path()))
        {
            Ok(canonical)
        } else {
            Err(format!(
                "{} is outside --root and its package directories",
                path.display()
            )
            .into())
        }
    }

    fn package_uri(&self, path: &Path) -> Option<CliResult<AssetUri>> {
        if let Some((package, relative, _)) = self
            .packages
            .iter()
            .filter_map(|(package, dir)| {
                let relative = dir.relative(path)?;
                let depth = path.components().count() - relative.components().count();
                Some((package, relative, depth))
            })
            .max_by_key(|(_, _, depth)| *depth)
        {
            return Some(
                logical_name(relative)
                    .and_then(|name| Ok(AssetUri::new(&format!("{package}/{name}"))?)),
            );
        }
        None
    }
}

fn read_package_manifest(
    source: &str,
    root: &PinnedDirectory,
    package: Option<&PinnedDirectory>,
    confined: bool,
) -> Result<PackageManifest, String> {
    let workspace = if let Some(package) = package {
        let directory = package.path();
        let boundary = if confined {
            root.path()
        } else {
            directory.ancestors().last().unwrap_or(directory)
        };
        root.verify().map_err(|error| error.to_string())?;
        package.verify().map_err(|error| error.to_string())?;
        let workspace = enclosing_workspace(directory, Some(boundary), |path| {
            (dunce::canonicalize(path).ok()?.as_path() == path)
                .then(|| String::from_utf8(read_source(boundary, path).ok()?).ok())?
        });
        package.verify().map_err(|error| error.to_string())?;
        root.verify().map_err(|error| error.to_string())?;
        workspace.map(|(_, workspace)| workspace).transpose()?
    } else {
        None
    };
    read_manifest_with_workspace(source, workspace.as_ref())
}

fn directory(path: &Path) -> CliResult<PathBuf> {
    let dir = dunce::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", path.display()).into());
    }
    Ok(dir)
}

fn disk_origin(path: &Path) -> String {
    format!(
        "disk:{}",
        fret_tooling::sha256(path.as_os_str().as_encoded_bytes())
    )
}

pub(super) fn asset_files(root: &Path, extension: &str) -> CliResult<Vec<PathBuf>> {
    let mut directories = vec![root.to_owned()];
    let mut files = Vec::new();
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                directories.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == extension) {
                files.push(path);
            }
        }
    }
    if files.is_empty() {
        return Err(format!("{}: no .{extension} files found", root.display()).into());
    }
    files.sort();
    Ok(files)
}

fn package_path(path: &Path) -> bool {
    path.to_str().is_some_and(|path| path.starts_with('@'))
}

fn logical_uri(path: &Path) -> CliResult<AssetUri> {
    Ok(AssetUri::new(&logical_name(path)?)?)
}

fn logical_name(path: &Path) -> CliResult<String> {
    let mut parts = Vec::new();
    for part in path.components() {
        match part {
            Component::Normal(part) => {
                parts.push(part.to_str().ok_or("expected a UTF-8 source path")?)
            }
            Component::CurDir => {}
            _ => return Err("expected a source path relative to its root".into()),
        }
    }
    Ok(parts.join("/"))
}

struct FilesProvider<'a>(&'a Files);

impl AssetProvider for FilesProvider<'_> {
    fn package_roots(&self) -> &PackageRoots {
        self.0.package_roots()
    }
    fn companion_palette_candidates(&self, package: &str) -> Vec<AssetUri> {
        self.0.companion_palette_candidates(package)
    }
    fn discover(&mut self, directory: &AssetDirectory) -> AssetDiscovery {
        self.0.discover_directory(directory)
    }
    fn fetch(&mut self, uri: &str) -> AssetStatus {
        self.0.read(uri)
    }
    fn revision(&self, _uri: &str) -> Option<u64> {
        None
    }
}

impl AssetProvider for Files {
    fn package_roots(&self) -> &PackageRoots {
        &self.roots
    }

    fn discover(&mut self, directory: &AssetDirectory) -> AssetDiscovery {
        self.discover_directory(directory)
    }

    fn companion_palette_candidates(&self, package: &str) -> Vec<AssetUri> {
        let mut candidates = self.disk_palette_candidates(package).unwrap_or_default();
        if self.builtin {
            let builtin = BuiltinAssetProvider::new();
            let assets = builtin
                .manifest()
                .packages()
                .iter()
                .find(|entry| entry.package_id() == package)
                .into_iter()
                .flat_map(|entry| entry.assets());
            candidates.extend(
                assets
                    .filter(|asset| asset.kind() == AssetKind::Blueprint)
                    .filter_map(|asset| builtin.package_roots().resolve(asset.uri()).ok())
                    .filter(|uri| uri.companion_palette_directory_scope() == Some(package)),
            );
        }
        candidates
    }

    fn fetch(&mut self, uri: &str) -> AssetStatus {
        self.read(uri)
    }
    fn revision(&self, _uri: &str) -> Option<u64> {
        None
    }
}

impl Files {
    fn discover_directory(&self, directory: &AssetDirectory) -> AssetDiscovery {
        if directory.scheme().is_some() {
            return AssetDiscovery::Unsupported;
        }
        let base = if let Some(package) = directory.package_id() {
            let Some(base) = self.packages.get(package) else {
                return AssetDiscovery::Absent;
            };
            &base.directory
        } else {
            self.pinned_root()
        };
        let list = || -> io::Result<AssetDiscovery> {
            self.pinned_root().verify()?;
            base.verify()?;
            let logical = base.path().join(directory.rel_path());
            let path = dunce::canonicalize(&logical)?;
            if !path.starts_with(base.path()) {
                return Ok(AssetDiscovery::Denied(
                    "directory is outside its mapped root".into(),
                ));
            }
            if !path.metadata()?.is_dir() {
                return Ok(AssetDiscovery::Absent);
            }
            let entries = fs::read_dir(&path)?
                .take(AssetDiscovery::MAX_ENTRIES + 1)
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<io::Result<Vec<_>>>()?;
            base.verify()?;
            self.pinned_root().verify()?;
            if dunce::canonicalize(logical)? != path {
                return Ok(AssetDiscovery::Failed(
                    "directory changed while listing assets".into(),
                ));
            }
            if entries.len() > AssetDiscovery::MAX_ENTRIES {
                return Ok(AssetDiscovery::Failed(
                    "asset directory entry limit exceeded".into(),
                ));
            }
            Ok(AssetDiscovery::Entries(
                entries
                    .into_iter()
                    .filter_map(|name| name.into_string().ok())
                    .collect(),
            ))
        };
        match list() {
            Ok(discovery) => discovery,
            Err(error) if error.kind() == io::ErrorKind::NotFound => AssetDiscovery::Absent,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                AssetDiscovery::Denied("cannot access the mapped asset directory".into())
            }
            Err(error) => AssetDiscovery::Failed(
                format!("cannot list asset directory: {}", error.kind()).into(),
            ),
        }
    }

    fn disk_palette_candidates(&self, package: &str) -> Option<Vec<AssetUri>> {
        let base = &self.packages.get(package)?.directory;
        self.pinned_root().verify().ok()?;
        base.verify().ok()?;
        let directory = base.path().join("src/themes");
        if !directory.symlink_metadata().ok()?.is_dir() {
            return None;
        }
        let candidates = fs::read_dir(&directory)
            .ok()?
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .filter_map(|entry| {
                let name = entry.file_name();
                self.roots
                    .resolve(&format!("{package}/src/themes/{}", name.to_str()?))
                    .ok()
            })
            .filter(|uri| uri.companion_palette_directory_scope() == Some(package))
            .collect();
        base.verify().ok()?;
        self.pinned_root().verify().ok()?;
        Some(candidates)
    }

    fn read(&self, uri: &str) -> AssetStatus {
        let resolved = match self.roots.resolve(uri) {
            Ok(resolved) => resolved,
            Err(error) => return AssetStatus::Error(format!("{uri}: {error}").into()),
        };
        let base = match resolved.package_id() {
            Some(package) => match self.packages.get(package) {
                Some(base) => base,
                None => {
                    return AssetStatus::Error(
                        format!("no directory mapped for package {package:?}").into(),
                    );
                }
            },
            None => &self.root,
        };
        let read = || -> io::Result<Vec<u8>> {
            self.pinned_root().verify()?;
            let directory = &base.directory;
            directory.verify()?;
            let bytes = read_source(
                directory.path(),
                &directory.path().join(resolved.rel_path()),
            );
            directory.verify()?;
            self.pinned_root().verify()?;
            bytes
        };
        let result = read();
        match result {
            Ok(bytes) => {
                let digest = fret_tooling::sha256(&bytes);
                let rev = u64::from_str_radix(&digest[..16], 16).unwrap_or_default();
                AssetStatus::Ready {
                    bytes: AssetBytes::Shared(bytes.into()),
                    rev,
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => AssetStatus::NotFound,
            Err(error) => AssetStatus::Error(format!("{uri}: {error}").into()),
        }
    }
}

pub(super) fn read_source(base: &Path, logical: &Path) -> io::Result<Vec<u8>> {
    let path = dunce::canonicalize(logical)?;
    if !path.starts_with(base) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "source is outside its mapped directory",
        ));
    }
    let expected = path.symlink_metadata()?;
    if !expected.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "source is not a regular file",
        ));
    }
    let opened = OpenSource::open(base, &path)?;
    let file = &opened.file;
    let before = file.metadata()?;
    verify_opened_path(logical, &path, file, &expected, &before)?;
    if before.len() > fret_tooling::MAX_SOURCE_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "source exceeds 64 MiB",
        ));
    }
    let mut bytes = Vec::new();
    file.take(before.len() + 1).read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    verify_opened_path(logical, &path, file, &before, &after)?;
    if bytes.len() as u64 != before.len() {
        return Err(changed_during_read());
    }
    Ok(bytes)
}

struct OpenSource {
    file: File,
    #[cfg(windows)]
    _parents: Vec<File>,
}

impl OpenSource {
    #[cfg(not(windows))]
    fn open(_base: &Path, path: &Path) -> io::Result<Self> {
        let mut options = File::options();
        options.read(true);
        #[cfg(target_vendor = "apple")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            const O_NOFOLLOW_ANY: i32 = 0x2000_0000;
            const O_NONBLOCK: i32 = 0x4;
            options.custom_flags(O_NOFOLLOW_ANY | O_NONBLOCK);
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            use std::os::unix::fs::OpenOptionsExt;
            const O_NONBLOCK: i32 = if cfg!(any(target_arch = "mips", target_arch = "mips64")) {
                0x80
            } else if cfg!(target_arch = "sparc64") {
                0x4000
            } else {
                0x800
            };
            options.custom_flags(O_NONBLOCK);
        }
        Ok(Self {
            file: options.open(path)?,
        })
    }

    #[cfg(windows)]
    fn open(base: &Path, path: &Path) -> io::Result<Self> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const SHARE_READ: u32 = 0x1;
        const SHARE_WRITE: u32 = 0x2;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const REPARSE_POINT: u32 = 0x400;
        const DEVICE: u32 = 0x40;

        // Keep the canonical path pinned from the package root until the read finishes.
        let ancestors: Vec<_> = path
            .ancestors()
            .skip(1)
            .take_while(|parent| parent.starts_with(base))
            .collect();
        let mut parents = Vec::with_capacity(ancestors.len());
        for parent in ancestors.into_iter().rev() {
            let dir = File::options()
                .read(true)
                .share_mode(SHARE_READ | SHARE_WRITE)
                .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
                .open(parent)?;
            let metadata = dir.metadata()?;
            if !metadata.is_dir() || metadata.file_attributes() & REPARSE_POINT != 0 {
                return Err(changed_during_read());
            }
            parents.push(dir);
        }
        let file = File::options()
            .read(true)
            .share_mode(SHARE_READ)
            .custom_flags(OPEN_REPARSE_POINT)
            .open(path)?;
        if file.metadata()?.file_attributes() & (REPARSE_POINT | DEVICE) != 0 {
            return Err(changed_during_read());
        }
        Ok(Self {
            file,
            _parents: parents,
        })
    }
}

fn verify_opened_path(
    logical: &Path,
    path: &Path,
    _file: &File,
    expected: &Metadata,
    opened: &Metadata,
) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::fd::AsRawFd;
        let descriptor = Path::new("/proc/self/fd").join(_file.as_raw_fd().to_string());
        if descriptor.read_link()? != path {
            return Err(changed_during_read());
        }
    }
    if same_file_version(expected, opened)
        && dunce::canonicalize(logical)? == path
        && same_file_version(opened, &path.symlink_metadata()?)
    {
        Ok(())
    } else {
        Err(changed_during_read())
    }
}

fn changed_during_read() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "source changed while opening or reading",
    )
}

pub(super) fn same_file_version(expected: &Metadata, actual: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let identity = |metadata: &Metadata| {
            (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            )
        };
        if identity(expected) != identity(actual) {
            return false;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if expected.creation_time() != actual.creation_time() {
            return false;
        }
    }
    actual.is_file()
        && expected.len() == actual.len()
        && expected.modified().ok() == actual.modified().ok()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn rejects_a_handle_with_the_wrong_identity() {
        let path = dunce::canonicalize(Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/lib.rs"
        )))
        .unwrap();
        let expected = path.symlink_metadata().unwrap();
        let wrong_file = File::open(path.with_file_name("main.rs")).unwrap();
        let error = verify_opened_path(
            &path,
            &path,
            &wrong_file,
            &expected,
            &wrong_file.metadata().unwrap(),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("source changed"));
    }
}

#[cfg(test)]
mod mount_rewrite_tests {
    use super::*;

    #[test]
    fn mounted_package_rewrites_transitive_relative_path_dependency() {
        let root =
            std::env::temp_dir().join(format!("fret-cli-mount-rewrite-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let root = dunce::canonicalize(&root).unwrap();
        let icons_dir = root.join("external_icons");
        let app_dir = root.join("external_app");
        let preview_dir = root.join("preview");
        fs::create_dir_all(icons_dir.join("src")).unwrap();
        fs::create_dir_all(app_dir.join("src")).unwrap();
        fs::create_dir_all(&preview_dir).unwrap();

        fs::write(
            icons_dir.join("fret.toml"),
            r#"[package]
name = "@test/icons"
version = "1.0.0"
role = "library"
fret = "1"
entry = "src/lib.fret"

[exports]
"." = "src/lib.fret"
"#,
        )
        .unwrap();
        fs::write(
            icons_dir.join("src/lib.fret"),
            "@fret(1)\nexport component Glyph() { box(w: 12dp, h: 12dp) }\n",
        )
        .unwrap();

        // Notice `path = "../does_not_exist_under_mount_root"` mirrors `../fret-ui-icons`
        // when `@test/app` is mounted via `--package` into an unrelated preview directory.
        fs::write(
            app_dir.join("fret.toml"),
            r#"[package]
name = "@test/app"
version = "1.0.0"
role = "library"
fret = "1"
entry = "src/lib.fret"

[exports]
"." = "src/lib.fret"

[dependencies]
"@test/icons" = { version = "1.0.0", path = "../unmounted_relative_icons" }
"#,
        )
        .unwrap();
        fs::write(
            app_dir.join("src/lib.fret"),
            "@fret(1)\nimport { Glyph } from \"@test/icons\"\nexport component Chip() { row { Glyph() } }\n",
        )
        .unwrap();

        fs::write(
            preview_dir.join("fret.toml"),
            r#"[package]
name = "@test/preview"
version = "1.0.0"
role = "app"
fret = "1"
entry = "preview.fret"

[dependencies]
"@test/app" = "1.0.0"
"#,
        )
        .unwrap();
        fs::write(
            preview_dir.join("preview.fret"),
            "@fret(1)\nimport { Chip } from \"@test/app\"\nexport component Main() { Chip() }\n",
        )
        .unwrap();

        let mut packages = BTreeMap::new();
        packages.insert("@test/app".to_owned(), app_dir.clone());
        packages.insert("@test/icons".to_owned(), icons_dir.clone());
        let sources = Sources {
            packages,
            ..Default::default()
        };
        let (files, _) = sources
            .resolve(&preview_dir.join("preview.fret"))
            .expect("resolve preview project with mounted packages");
        let output = files
            .compile_at(&preview_dir, |_| None, None)
            .expect("compile_at must rewrite transitive relative paths inside mounted packages");
        assert!(
            output.diagnostics.is_empty(),
            "unexpected diagnostics: {:?}",
            output.diagnostics
        );
        assert!(output.fretb().is_some());
        let _ = fs::remove_dir_all(&root);
    }
}
