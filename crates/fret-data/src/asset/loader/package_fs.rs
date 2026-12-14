use std::{cell::RefCell, collections::BTreeSet, sync::Arc};

use fret_compiler::{LOCKFILE_FILENAME, PackageFs};
use rustc_hash::FxHashMap;

use super::{
    AssetDirectory, AssetDiscovery, AssetProvider, AssetStatus, AssetUri, AssetWatches,
    BlueprintError, LoadOptions, LoadOutcome, PackageRoots, SourceSpan, SourceStore, invalid,
};
use crate::asset::{AssetDependency, ImportProjection, poll_asset};
use crate::blueprint::{BlueprintNode, SourceSnapshot, source_compile};

pub(super) use fret_compiler::MANIFEST_FILENAME;

const MAX_SOURCE_FILES: usize = 256;
const MAX_INPUT_FILES: usize = 4096;
const MAX_DIRECTORIES: usize = 4096;
const MAX_LISTED_ENTRIES: usize = 16_384;

pub(super) enum PackageMode {
    Document {
        entry: AssetUri,
        base: Option<AssetDirectory>,
        entry_path: String,
        manifest: String,
    },
    Package {
        ceiling: AssetDirectory,
        compiler_base: String,
        compiler_root: String,
        manifest: AssetUri,
    },
}

impl PackageMode {
    pub(super) fn document(entry: &AssetUri, ceiling: Option<&AssetDirectory>) -> Self {
        let base = ceiling
            .cloned()
            .or_else(|| AssetDirectory::of(entry).map(|dir| dir.root()));
        let relative = base
            .as_ref()
            .and_then(|base| base.suffix(entry.as_str()))
            .or_else(|| entry.scheme_path())
            .unwrap_or_else(|| entry.rel_path());
        let entry_path = format!("src/{relative}");
        let manifest = source_compile::document_manifest(&entry_path);
        Self::Document {
            entry: entry.clone(),
            base,
            entry_path,
            manifest,
        }
    }

    pub(super) fn package(
        directory: AssetDirectory,
        ceiling: AssetDirectory,
        manifest: AssetUri,
        roots: &PackageRoots,
    ) -> Self {
        let compiler_base = ceiling.package_id().map_or_else(String::new, |id| {
            join(
                roots.package_directory(id).unwrap_or(id),
                ceiling.rel_path(),
            )
        });
        let compiler_root = join(
            &compiler_base,
            ceiling.suffix(directory.as_str()).unwrap_or_default(),
        );
        Self::Package {
            ceiling,
            compiler_base,
            compiler_root,
            manifest,
        }
    }

    pub(super) fn compiler_root(&self) -> &str {
        match self {
            Self::Document { .. } => "",
            Self::Package { compiler_root, .. } => compiler_root,
        }
    }

    pub(super) fn manifest_uri(&self) -> Option<&AssetUri> {
        match self {
            Self::Document { .. } => None,
            Self::Package { manifest, .. } => Some(manifest),
        }
    }
}

fn join(base: &str, relative: &str) -> String {
    if base.is_empty() || relative.is_empty() {
        format!("{base}{relative}")
    } else {
        format!("{base}/{relative}")
    }
}

fn relative_to<'a>(path: &'a str, base: &str) -> Option<&'a str> {
    if base.is_empty() {
        Some(path)
    } else if path == base {
        Some("")
    } else {
        path.strip_prefix(base)?.strip_prefix('/')
    }
}

pub(super) struct ProviderPackage<'a, 'options> {
    pub(super) mode: PackageMode,
    pub(super) roots: &'options PackageRoots,
    pub(super) state: RefCell<ProviderReads<'a, 'options>>,
}

impl PackageMode {
    // Compiler paths are rooted at the discovery ceiling, plus explicitly mapped packages.
    // A second spelling for the same package would give it a second linker identity.
    fn location<'a>(
        &self,
        roots: &PackageRoots,
        path: &'a str,
    ) -> Option<(AssetDirectory, &'a str)> {
        let PackageMode::Package {
            ceiling,
            compiler_base,
            compiler_root,
            ..
        } = self
        else {
            return None;
        };
        let local = relative_to(path, compiler_base);
        let mapping = roots
            .iter()
            .filter_map(|id| {
                let directory = roots.package_directory(id).unwrap_or(id);
                Some((id, directory, relative_to(path, directory)?))
            })
            .max_by_key(|(_, directory, _)| directory.len());
        if let Some((id, directory, relative)) = mapping
            && Some(id) != ceiling.package_id()
            && !(local.is_some()
                && relative_to(path, compiler_root).is_some()
                && relative_to(compiler_root, directory).is_some())
        {
            return Some((AssetDirectory::new(roots, id).ok()?, relative));
        }
        Some((ceiling.clone(), local?))
    }

    pub(super) fn file(&self, roots: &PackageRoots, path: &str) -> Option<AssetUri> {
        if let PackageMode::Document {
            entry,
            base,
            entry_path,
            ..
        } = self
        {
            let relative = path.strip_prefix("src/")?;
            if path == entry_path {
                return Some(entry.clone());
            }
            if relative.ends_with(".fret") {
                return base.as_ref()?.file(roots, relative).ok();
            }
            return None;
        }
        let (base, relative) = self.location(roots, path)?;
        base.file(roots, relative).ok()
    }

    fn directory(&self, roots: &PackageRoots, path: &str) -> Option<AssetDirectory> {
        let (base, relative) = self.location(roots, path.trim_end_matches('/'))?;
        if relative.is_empty() {
            return Some(base);
        }
        AssetDirectory::of(
            &base
                .file(roots, &format!("{relative}/{MANIFEST_FILENAME}"))
                .ok()?,
        )
    }
}

impl PackageFs for ProviderPackage<'_, '_> {
    fn list_import_dir(&self, _path: &str) -> Option<Vec<String>> {
        // Speculative candidates must never enter the loader's read set.
        None
    }

    fn list_dir(&self, path: &str) -> Option<Vec<String>> {
        if let PackageMode::Document { .. } = self.mode {
            return path
                .is_empty()
                .then(|| vec![MANIFEST_FILENAME.into(), "src".into()]);
        }
        let directory = self.mode.directory(self.roots, path)?;
        let mut state = self.state.borrow_mut();
        let manifest = directory.file(self.roots, MANIFEST_FILENAME).ok()?;
        if state.error.is_some() || !state.allows(&manifest) {
            return None;
        }
        match state.discover(&directory) {
            AssetDiscovery::Entries(entries) => Some(entries),
            AssetDiscovery::Absent => None,
            AssetDiscovery::Unsupported | AssetDiscovery::Partial(_) => {
                state.error = Some(invalid(
                    SourceSpan::default(),
                    format!("package discovery is unsupported in `{directory}`"),
                ));
                None
            }
            AssetDiscovery::Pending => {
                state.note_pending(manifest);
                None
            }
            AssetDiscovery::Denied(message) | AssetDiscovery::Failed(message) => {
                state.error = Some(invalid(
                    SourceSpan::default(),
                    format!("{directory}: {message}"),
                ));
                None
            }
        }
    }

    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        if let PackageMode::Document { manifest, .. } = &self.mode
            && path == MANIFEST_FILENAME
        {
            return Some(manifest.as_bytes().to_vec());
        }
        let uri = self.mode.file(self.roots, path)?;
        let mut state = self.state.borrow_mut();
        if state.error.is_some() {
            return None;
        }
        let result = if path.ends_with(".fret") {
            state.read_source(&uri)
        } else if path.rsplit('/').next() == Some(MANIFEST_FILENAME) {
            state.read_manifest(&uri)
        } else {
            state.read_file(&uri)
        };
        match result {
            Ok(bytes) => bytes,
            Err(error) => {
                state.error = Some(error);
                None
            }
        }
    }
}

pub(super) struct ProviderReads<'a, 'options> {
    provider: &'a mut dyn AssetProvider,
    sources: &'a mut SourceStore,
    pub(super) watches: &'a mut AssetWatches,
    roots: &'options PackageRoots,
    options: LoadOptions<'options>,
    directories: FxHashMap<AssetDirectory, AssetDiscovery>,
    entry_count: usize,
    files: FxHashMap<AssetUri, AssetStatus>,
    source_files: FxHashMap<AssetUri, Option<usize>>,
    pub(super) ready: Vec<ReadySource>,
    pub(super) pending: Vec<AssetUri>,
    pub(super) error: Option<BlueprintError>,
}

pub(super) struct ReadySource {
    pub(super) dependency: AssetDependency,
    pub(super) snapshot: Arc<SourceSnapshot>,
    pub(super) declarations: Vec<BlueprintNode>,
}

impl<'a, 'options> ProviderReads<'a, 'options> {
    pub(super) fn new(
        provider: &'a mut dyn AssetProvider,
        sources: &'a mut SourceStore,
        watches: &'a mut AssetWatches,
        roots: &'options PackageRoots,
        options: LoadOptions<'options>,
    ) -> Self {
        Self {
            provider,
            sources,
            watches,
            roots,
            options,
            directories: FxHashMap::default(),
            entry_count: 0,
            files: FxHashMap::default(),
            source_files: FxHashMap::default(),
            ready: Vec::new(),
            pending: Vec::new(),
            error: None,
        }
    }

    pub(super) fn allows(&self, uri: &AssetUri) -> bool {
        self.options
            .policies
            .check_asset(uri, SourceSpan::default())
            .is_ok()
    }

    pub(super) fn watch_file(&mut self, uri: &AssetUri) {
        self.watches.files.insert(uri.clone());
    }

    pub(super) fn watch_manifest(
        &mut self,
        directory: &AssetDirectory,
        uri: &AssetUri,
        listing: &AssetDiscovery,
    ) {
        if !matches!(listing, AssetDiscovery::Unsupported) {
            self.watch_file(uri);
        }
        if matches!(listing, AssetDiscovery::Entries(entries) | AssetDiscovery::Partial(entries) if entries.iter().any(|name| name == MANIFEST_FILENAME))
            && let Ok(lock) = directory.file(self.roots, LOCKFILE_FILENAME)
            && self.allows(&lock)
        {
            self.watch_file(&lock);
        }
    }

    pub(super) fn discover(&mut self, directory: &AssetDirectory) -> AssetDiscovery {
        if let Some(result) = self.directories.get(directory) {
            return result.clone();
        }
        if self.directories.len() >= MAX_DIRECTORIES {
            return AssetDiscovery::Failed("package directory query limit exceeded".into());
        }
        let result = if directory
            .scheme()
            .is_some_and(|scheme| !self.provider.supports_scheme(scheme))
        {
            AssetDiscovery::Unsupported
        } else {
            match self.provider.discover(directory) {
                AssetDiscovery::Entries(entries) => self.complete_listing(entries),
                AssetDiscovery::Partial(entries) => match self.complete_listing(entries) {
                    AssetDiscovery::Entries(entries) => AssetDiscovery::Partial(entries),
                    other => other,
                },
                other => other,
            }
        };
        if !matches!(result, AssetDiscovery::Unsupported) {
            self.watches.directories.insert(directory.clone());
        }
        self.directories.insert(directory.clone(), result.clone());
        result
    }

    fn complete_listing(&mut self, entries: Vec<String>) -> AssetDiscovery {
        if entries.len() > AssetDiscovery::MAX_ENTRIES
            || self.entry_count + entries.len() > MAX_LISTED_ENTRIES
        {
            return AssetDiscovery::Failed("package directory entry limit exceeded".into());
        }
        self.entry_count += entries.len();
        if entries.iter().any(|name| {
            name.is_empty() || matches!(name.as_str(), "." | "..") || name.contains(['/', '\\'])
        }) {
            return AssetDiscovery::Failed(
                "package directory contains an invalid child name".into(),
            );
        }
        AssetDiscovery::Entries(
            entries
                .into_iter()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
        )
    }

    pub(super) fn fetch(&mut self, uri: &AssetUri) -> Result<AssetStatus, BlueprintError> {
        if let Some(status) = self.files.get(uri) {
            return Ok(status.clone());
        }
        let span = SourceSpan::default();
        self.options.policies.check_asset(uri, span)?;
        if self.files.len() >= MAX_INPUT_FILES {
            return Err(invalid(span, "package input file limit exceeded"));
        }
        self.watch_file(uri);
        let status = poll_asset(self.provider, uri);
        if matches!(status, AssetStatus::Pending) {
            self.note_pending(uri.clone());
        }
        self.files.insert(uri.clone(), status.clone());
        Ok(status)
    }

    fn read_source(&mut self, uri: &AssetUri) -> Result<Option<Vec<u8>>, BlueprintError> {
        if let Some(index) = self.source_files.get(uri) {
            return Ok(index.map(|index| self.ready[index].snapshot.bytes().to_vec()));
        }
        let span = SourceSpan::default();
        if self.source_files.len() >= MAX_SOURCE_FILES {
            return Err(invalid(span, "source file limit exceeded"));
        }
        let index = match self.fetch(uri)? {
            AssetStatus::Ready { bytes, rev } => {
                let index = self.ready.len();
                let file_id = index as u32;
                let snapshot = self.sources.retain_revision(uri, rev, bytes);
                let declarations =
                    source_compile::source_metadata(&snapshot, file_id, self.options.limits)?;
                self.ready.push(ReadySource {
                    dependency: AssetDependency {
                        uri: uri.clone(),
                        rev,
                        file_id,
                        namespace: Default::default(),
                        projection: ImportProjection {
                            activation: None,
                            imports: Vec::new(),
                        },
                    },
                    snapshot,
                    declarations,
                });
                Some(index)
            }
            AssetStatus::Pending => None,
            AssetStatus::NotFound => {
                return Err(invalid(span, format!("source module `{uri}` is missing")));
            }
            AssetStatus::Error(message) => return Err(invalid(span, format!("{uri}: {message}"))),
        };
        self.source_files.insert(uri.clone(), index);
        Ok(index.map(|index| self.ready[index].snapshot.bytes().to_vec()))
    }

    fn read_manifest(&mut self, uri: &AssetUri) -> Result<Option<Vec<u8>>, BlueprintError> {
        let Some(directory) = AssetDirectory::of(uri).filter(|_| self.allows(uri)) else {
            return Ok(None);
        };
        let listing = self.discover(&directory);
        self.watch_manifest(&directory, uri, &listing);
        match listing {
            AssetDiscovery::Entries(entries) => {
                if let Some(error) = manifest_case_error(&directory, &entries) {
                    return Err(error);
                }
                if entries.iter().any(|name| name == MANIFEST_FILENAME) {
                    return self.read_file(uri);
                }
            }
            AssetDiscovery::Pending => self.note_pending(uri.clone()),
            AssetDiscovery::Denied(message) | AssetDiscovery::Failed(message) => {
                return Err(invalid(SourceSpan::default(), format!("{uri}: {message}")));
            }
            AssetDiscovery::Absent | AssetDiscovery::Unsupported => {}
            AssetDiscovery::Partial(_) => {
                return Err(invalid(
                    SourceSpan::default(),
                    format!("{uri}: incomplete package directory listing"),
                ));
            }
        }
        Ok(None)
    }

    fn read_file(&mut self, uri: &AssetUri) -> Result<Option<Vec<u8>>, BlueprintError> {
        match self.fetch(uri)? {
            AssetStatus::Ready { bytes, .. } => Ok(Some(bytes.as_ref().to_vec())),
            AssetStatus::Pending | AssetStatus::NotFound => Ok(None),
            AssetStatus::Error(message) => {
                Err(invalid(SourceSpan::default(), format!("{uri}: {message}")))
            }
        }
    }

    pub(super) fn diagnostic_source(&self, uri: &AssetUri) -> Option<(u32, &Arc<SourceSnapshot>)> {
        let file = self.ready.get((*self.source_files.get(uri)?)?)?;
        Some((file.dependency.file_id, &file.snapshot))
    }

    pub(super) fn note_pending(&mut self, uri: AssetUri) {
        if !self.pending.contains(&uri) {
            self.pending.push(uri);
        }
    }

    pub(super) fn into_pending(self) -> LoadOutcome {
        LoadOutcome::Pending {
            uris: self.pending,
            dependencies: self.ready.into_iter().map(|file| file.dependency).collect(),
        }
    }
}

pub(super) fn manifest_case_error(
    directory: &AssetDirectory,
    entries: &[String],
) -> Option<BlueprintError> {
    for required in [MANIFEST_FILENAME, LOCKFILE_FILENAME] {
        if let Some(name) = entries
            .iter()
            .find(|name| *name != required && name.eq_ignore_ascii_case(required))
        {
            return Some(invalid(
                SourceSpan::default(),
                format!(
                    "E601: filename `{}` must be exact lowercase `{required}`",
                    join(directory.as_str(), name)
                ),
            ));
        }
    }
    None
}
