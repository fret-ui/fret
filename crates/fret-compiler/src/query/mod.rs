//! Session-local query graph with request-scoped topological evaluation.
mod anchors;
mod backend;
pub(crate) use backend::{Inputs, collect_binding_owners};
mod compile;
mod frontend;
pub(crate) mod import_suggestions;
mod library;
pub(crate) use library::LoadedCatalogs;
pub(crate) use library::resolve_packages;
mod summary;
mod surface;

use crate::{
    CompilerDiagnostic, PackageRole,
    hir::{self, HirModule, ItemTree, Lowered, OwnerId, SourceMap},
    sema::{ComponentContract, ComponentSummary, ModuleItemTable, ModuleScope, ModuleSemantics},
};
pub use frontend::FrontendStatus;
use frontend::Snapshot;
pub use library::{
    CompiledLibrary, LoadedProject, PublicExportSymbol, PublicNominalDef, SharedCompiledLibraries,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use surface::{Resolved, Selection};

/// Stable file identity supplied by the session owner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(u32);
impl FileId {
    /// Construct a file identity in this session's namespace.
    pub const fn new(id: u32) -> Self {
        Self(id)
    }
    /// Return the underlying numeric session identifier.
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// The package boundary used for import visibility and nominal type identity.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PackageId(u32);
impl PackageId {
    /// Construct a package identity in this session.
    pub const fn new(id: u32) -> Self {
        Self(id)
    }
    /// Return the underlying numeric package identifier.
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Bindings from decoded import paths to files in this session.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Manifest {
    package: PackageId,
    paths: BTreeMap<String, FileId>,
}
impl Manifest {
    /// Construct a manifest for one package.
    pub fn new(package: PackageId, paths: BTreeMap<String, FileId>) -> Self {
        Self { package, paths }
    }
    /// Owning package.
    pub fn package(&self) -> PackageId {
        self.package
    }
    /// Import path bindings for this file.
    pub fn paths(&self) -> &BTreeMap<String, FileId> {
        &self.paths
    }
}
impl<const N: usize> From<[(String, FileId); N]> for Manifest {
    fn from(paths: [(String, FileId); N]) -> Self {
        Self::new(PackageId::default(), paths.into())
    }
}

/// Session-level package specification used to assemble immutable [`CompiledLibrary`] artifacts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PackageSpec {
    /// Root used for package-relative identities in the binary ABI.
    pub root: String,
    /// Validated build settings retained by the package graph loader.
    pub manifest: Option<Arc<crate::PackageManifest>>,
    /// Contained resource snapshots used by binary queries.
    pub resources: BTreeMap<String, Arc<[u8]>>,
    /// Declared package name (e.g. `@fret_ui/app`).
    pub name: String,
    /// Package role (`Library`, `App`, or `Mod`).
    pub role: PackageRole,
    /// Optional App/Mod entry module.
    pub entry: Option<FileId>,
    /// Public facade exports keyed by manifest subpath (`"."`, `"./sub"`, ...).
    pub exports: BTreeMap<String, FileId>,
    /// All modules belonging to this package mapped to normalized diagnostic paths.
    pub files: BTreeMap<FileId, String>,
    /// Direct package dependencies keyed by manifest dependency name.
    pub dependencies: BTreeMap<String, PackageId>,
    /// Declared dependencies used by the full owned source closure, including re-exports.
    pub used_dependencies: BTreeSet<String>,
    /// Optional target App package when `role == PackageRole::Mod`.
    pub mod_target: Option<PackageId>,
    /// True when compiling a `role = "library"` file projected as a preview App entry.
    pub projected_library_entry: bool,
}

impl Default for PackageSpec {
    fn default() -> Self {
        Self {
            root: String::new(),
            manifest: None,
            resources: BTreeMap::new(),
            name: String::new(),
            role: PackageRole::Library,
            entry: None,
            exports: BTreeMap::new(),
            files: BTreeMap::new(),
            dependencies: BTreeMap::new(),
            used_dependencies: BTreeSet::new(),
            mod_target: None,
            projected_library_entry: false,
        }
    }
}

/// Query families used for per-stage telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QueryKind {
    /// Source bytes.
    Source,
    /// Normalized diagnostic file path.
    FilePath,
    /// Import path bindings.
    Manifest,
    /// Package specification input.
    Package,
    /// Host mount profile and admission budgets.
    MountProfile,
    /// Mod archive packing option.
    PackMod,
    /// Host supplied root control catalog.
    ControlCatalog,
    /// Runtime supplied custom host tags.
    HostTags,
    /// Lossless syntax.
    Parse,
    /// Fused structural lowering, including source locations.
    Lower,
    /// Position-independent headers.
    ItemTree,
    /// External structural inputs after resolving reachable declarations.
    InterfaceHash,
    /// Body contents, independent of positions.
    Hir,
    /// Imported interfaces, independent of implementations.
    Imports,
    /// Only selected dependency names.
    Selection,
    /// Local body facts and imported contracts.
    ModuleSummary,
    /// Per-declaration HIR body projection for item-level early cutoff.
    ItemBody,
    /// Resolved lexical, package, and public scope for one module.
    ModuleScope,
    /// Non-component declaration signatures, tokens, themes, skins, and constants.
    ModuleItemTable,
    /// Semantic and taint diagnostics for non-component bodies in one module.
    ModuleDiagnostics,
    /// Body-fingerprint-independent component contract for downstream early cutoff.
    ComponentContract,
    /// Complete component summary including rendered-host slot projections and digest.
    ComponentSummary,
    /// Full typed-body semantic check output for one module.
    ModuleSemantics,
    /// Immutable compiled package library artifact with canonical public API and digest.
    CompiledLibrary,
    /// Error-only projection of a package's semantic diagnostics for cross-package early cutoff.
    PackageErrors,
    /// Bounded theme and skin specializations.
    ThemeSkinLut,
    /// Post-specialization diagnostics and proof gaps.
    LintPackage,
    /// Canonical binary payload.
    EmitPackageRom,
    /// Mod archive wrapping an emitted package.
    EmitProjectArchive,
}
use QueryKind as Q;

/// Interned root-catalog context identifier for root-sensitive semantic queries
/// (Salsa `interned` / `rustc` `ParamEnv` pattern).
///
/// `CatalogCtxId::EMPTY` is shared across all roots that declare no custom
/// manifest `[controls]` catalog so shared libraries achieve 100% cache reuse.
/// Distinct root manifest catalogs intern to distinct IDs so heterogeneous roots
/// sharing a library coexist in [`QueryDb`] without read-side revision mutations or
/// cache thrashing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub(super) enum CatalogCtxId {
    #[default]
    Empty,
    Manifest(u32),
    // The host replaces only the root catalog. A library retains its local
    // controls when checked as a dependency of a different root.
    Host(PackageId),
}

impl CatalogCtxId {
    pub(super) const EMPTY: Self = Self::Empty;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum MemoKey {
    Global(QueryKind),
    File(QueryKind, FileId),
    FileInCtx(QueryKind, FileId, CatalogCtxId),
    Item(QueryKind, OwnerId),
    ItemInCtx(QueryKind, OwnerId, CatalogCtxId),
    Package(QueryKind, PackageId),
    PackageInCtx(QueryKind, PackageId, CatalogCtxId),
}

impl MemoKey {
    const fn kind(self) -> QueryKind {
        match self {
            Self::Global(k)
            | Self::File(k, _)
            | Self::FileInCtx(k, _, _)
            | Self::Item(k, _)
            | Self::ItemInCtx(k, _, _)
            | Self::Package(k, _)
            | Self::PackageInCtx(k, _, _) => k,
        }
    }

    pub(super) const fn catalog_ctx(self) -> CatalogCtxId {
        match self {
            Self::FileInCtx(_, _, ctx)
            | Self::ItemInCtx(_, _, ctx)
            | Self::PackageInCtx(_, _, ctx) => ctx,
            Self::Global(_) | Self::File(_, _) | Self::Item(_, _) | Self::Package(_, _) => {
                CatalogCtxId::EMPTY
            }
        }
    }
}

type Revision = u64;

/// Failures are returned to the requesting caller and never cached as successes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryError {
    /// The requested source does not exist in the session.
    MissingSource(FileId),
    /// No file was bound for the imported path.
    MissingImport(FileId, String),
    /// The requested package specification does not exist in the session.
    MissingPackage(PackageId),
    /// Package manifest or import graph loading failed with diagnostics.
    PackageLoad(Vec<CompilerDiagnostic>),
    /// An explicit re-export target was missing, private, or narrower than the re-export visibility (E603).
    Visibility {
        /// Originating module.
        file: FileId,
        /// Requested binding.
        name: String,
    },
    /// A repeated active query, including the closing edge.
    Cycle(Vec<(QueryKind, FileId)>),
    /// Strict queries cannot consume an invalid snapshot.
    Frontend(FileId, FrontendStatus),
    /// An arena or range exceeded its budget.
    Arena(hir::ArenaError),
    /// Internal query key and value variants disagree.
    InconsistentValue,
}

/// Cumulative counts for one query family since the last reset.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueryStats {
    /// Already verified during this revision.
    pub hits: u64,
    /// Actual query executions, including equal outputs.
    pub recomputes: u64,
    /// Verified unchanged dependencies or equal recomputed values.
    pub early_cutoffs: u64,
    /// Memo records removed by the capacity policy.
    pub evictions: u64,
}

/// Resolved structural input fingerprint.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct InterfaceHash(pub u64);

/// Imported contracts and local structural facts.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModuleSummary {
    /// External view.
    pub interface: InterfaceHash,
    /// Same-package view.
    pub package_surface: InterfaceHash,
    /// Direct selected dependencies, in lexical order.
    pub imports: Arc<[(FileId, InterfaceHash)]>,
    /// Number of retained nodes.
    pub nodes: usize,
    /// Per-declaration contents in lexical order.
    pub contents: Box<[u64]>,
}

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Parse(Snapshot),
    Lower(Arc<Lowered>, Arc<str>),
    Items(Arc<ItemTree>),
    Hir(Arc<HirModule>),
    Bindings(PackageId, Arc<[FileId]>),
    Selected(Arc<Selection>),
    Resolved(Arc<Resolved>),
    Interface(InterfaceHash),
    Summary(Arc<ModuleSummary>),
    ItemBody(u64),
    ModuleScope(Arc<ModuleScope>),
    ModuleItemTable(Arc<ModuleItemTable>),
    ModuleDiagnostics(Arc<[CompilerDiagnostic]>),
    CompContract(Arc<ComponentContract>),
    CompSummary(Arc<ComponentSummary>),
    ModuleSema(Arc<ModuleSemantics>),
    CompiledLib(Arc<CompiledLibrary>),
    Lut(Arc<crate::sema::lut::ThemeSkinLut<u32>>),
    Report(Arc<crate::hir_lint::LintReport>),
    Product(Arc<crate::hir_emit::Product>),
    Binary(Arc<[u8]>),
}

#[derive(Debug, Clone)]
struct Memo {
    anchors: Box<[Option<anchors::DiagnosticAnchor>]>,
    changed_at: Revision,
    verified_at: Revision,
    used: u64,
    deps: Vec<(MemoKey, Revision)>,
    value: Value,
}

/// A session owns all inputs, clock stamps, and memoized query results.
#[derive(Debug, Clone)]
pub struct QueryDb {
    shared: Arc<BTreeMap<String, library::FrozenPackage>>,
    revision: Revision,
    sources: BTreeMap<FileId, (Arc<str>, Revision)>,
    manifests: BTreeMap<FileId, Manifest>,
    packages: BTreeMap<PackageId, (PackageSpec, Revision)>,
    file_paths: BTreeMap<FileId, (String, Revision)>,
    mount_profile: (fret_loader::MountProfile, Revision),
    pack_mod: (bool, Revision),
    control_catalog: (Option<crate::catalog::ControlCatalog>, Revision),
    host_tags: (Arc<[String]>, Revision),
    catalogs: BTreeMap<PackageId, library::LoadedCatalogs>,
    package_catalogs:
        BTreeMap<PackageId, Result<crate::catalog::ControlCatalog, CompilerDiagnostic>>,
    package_ids: BTreeMap<String, PackageId>,
    file_ids: BTreeMap<String, FileId>,
    next_pkg: u32,
    next_file: u32,
    memos: BTreeMap<MemoKey, Memo>,
    lru: BTreeSet<(u64, MemoKey)>,
    clock: u64,
    capacity: usize,
    request_depth: u32,
    catalog_ctx_ids: BTreeMap<[u8; 32], CatalogCtxId>,
    catalog_ctx_digests: Vec<[u8; 32]>,
    stats: BTreeMap<Q, QueryStats>,
}

impl Default for QueryDb {
    fn default() -> Self {
        Self::new(256)
    }
}

macro_rules! extract {
    ($v:expr,$kind:ident) => {
        match $v {
            Value::$kind(v) => v,
            _ => return Err(QueryError::InconsistentValue),
        }
    };
}
use extract;

impl QueryDb {
    /// Bound the number of resident records between requests.
    pub fn new(capacity: usize) -> Self {
        Self {
            shared: Arc::default(),
            capacity,
            request_depth: 0,
            catalog_ctx_ids: BTreeMap::new(),
            catalog_ctx_digests: Vec::new(),
            revision: 0,
            sources: BTreeMap::new(),
            manifests: BTreeMap::new(),
            packages: BTreeMap::new(),
            file_paths: BTreeMap::new(),
            mount_profile: (fret_loader::MountProfile::default(), 0),
            pack_mod: (true, 0),
            control_catalog: (None, 0),
            host_tags: (Arc::default(), 0),
            catalogs: BTreeMap::new(),
            package_catalogs: BTreeMap::new(),
            package_ids: BTreeMap::new(),
            file_ids: BTreeMap::new(),
            next_pkg: 0,
            next_file: 0,
            memos: BTreeMap::new(),
            lru: BTreeSet::new(),
            clock: 0,
            stats: BTreeMap::new(),
        }
    }

    /// Replace source bytes only on a real edit.
    pub fn set_source(&mut self, file: FileId, source: Arc<str>) {
        if self.sources.get(&file).is_none_or(|(s, _)| *s != source) {
            self.revision += 1;
            self.sources.insert(file, (source, self.revision));
        }
    }

    /// Remove a source and invalidate all readers.
    pub fn remove_source(&mut self, file: FileId) {
        if self.sources.remove(&file).is_some() {
            self.revision += 1;
        }
    }

    /// Replace package and import bindings for one file.
    pub fn set_manifest(&mut self, file: FileId, manifest: Manifest) {
        if self.manifests.get(&file) != Some(&manifest) {
            self.revision += 1;
            self.manifests.insert(file, manifest);
        }
    }

    /// Remove path bindings and package membership for one file.
    pub fn remove_manifest(&mut self, file: FileId) {
        if self.manifests.remove(&file).is_some() {
            self.revision += 1;
        }
    }

    /// Register or replace a package specification in this session.
    pub fn set_package(&mut self, package: PackageId, spec: PackageSpec) {
        for (&file, path) in &spec.files {
            self.set_file_path(file, path.clone());
        }
        if self.packages.get(&package).is_none_or(|(p, _)| *p != spec) {
            self.revision += 1;
            self.packages.insert(package, (spec, self.revision));
            self.catalogs
                .retain(|_, catalogs| !catalogs.contains(package));
        }
    }

    /// Remove a package specification and invalidate package readers.
    pub fn remove_package(&mut self, package: PackageId) {
        if self.packages.remove(&package).is_some() {
            self.package_catalogs.remove(&package);
            self.revision += 1;
            self.catalogs
                .retain(|_, catalogs| !catalogs.contains(package));
        }
    }

    /// Inspect a registered package specification.
    pub fn package_spec(&self, package: PackageId) -> Option<&PackageSpec> {
        self.packages.get(&package).map(|(spec, _)| spec)
    }

    /// Associate a human-readable normalized path with `file` for diagnostics.
    pub fn set_file_path(&mut self, file: FileId, path: impl Into<String>) {
        let path = path.into();
        if self.file_paths.get(&file).map(|(p, _)| p.as_str()) != Some(path.as_str()) {
            self.revision += 1;
            self.file_paths.insert(file, (path, self.revision));
        }
    }

    /// Return the registered diagnostic path for `file`, or a deterministic fallback.
    pub fn file_path(&self, file: FileId) -> String {
        self.file_paths
            .get(&file)
            .map(|(p, _)| p.clone())
            .unwrap_or_else(|| format!("file_{}.fret", file.raw()))
    }

    /// Replace the host mount profile used by binary emission and Mod admission checks.
    pub fn set_mount_profile(&mut self, profile: fret_loader::MountProfile) {
        let (current, _) = self.mount_profile;
        if current != profile
            || current.max_mod_blur_radius_dp.to_bits() != profile.max_mod_blur_radius_dp.to_bits()
        {
            self.revision += 1;
            self.mount_profile = (profile, self.revision);
        }
    }

    /// Inspect the active host mount profile.
    pub fn mount_profile(&self) -> fret_loader::MountProfile {
        self.mount_profile.0
    }

    /// Replace whether emitted Mod bundles are packed.
    pub fn set_pack_mod(&mut self, pack_mod: bool) {
        if self.pack_mod.0 != pack_mod {
            self.revision += 1;
            self.pack_mod = (pack_mod, self.revision);
        }
    }

    /// Whether emitted Mod bundles are packed.
    pub fn pack_mod(&self) -> bool {
        self.pack_mod.0
    }

    /// Replace the optional host-provided root control catalog.
    pub fn set_control_catalog(&mut self, catalog: Option<crate::catalog::ControlCatalog>) {
        if self.control_catalog.0.as_ref().map(|c| c.digest())
            == catalog.as_ref().map(|c| c.digest())
        {
            return;
        }
        self.revision += 1;
        self.control_catalog = (catalog, self.revision);
        for loaded in self.catalogs.values_mut() {
            loaded.set_globals(self.control_catalog.0.as_ref(), &self.host_tags.0);
        }
    }

    /// Replace runtime registered custom host tags.
    pub fn set_host_tags(&mut self, mut tags: Vec<String>) {
        tags.sort();
        tags.dedup();
        if self.host_tags.0.as_ref() != tags {
            self.revision += 1;
            self.host_tags = (tags.into(), self.revision);
            for loaded in self.catalogs.values_mut() {
                loaded.set_globals(self.control_catalog.0.as_ref(), &self.host_tags.0);
            }
        }
    }

    /// Runtime-registered custom host tags in canonical order.
    pub fn host_tags(&self) -> &[String] {
        &self.host_tags.0
    }

    /// Interns the effective root catalog without advancing the input revision.
    pub(super) fn catalog_ctx_for_root(&mut self, root: PackageId) -> CatalogCtxId {
        self.ensure_catalog_view(root);
        let Some(digest) = self
            .catalogs
            .get(&root)
            .and_then(|loaded| loaded.root_manifest_digest())
        else {
            return CatalogCtxId::EMPTY;
        };
        if self.control_catalog.0.is_some() {
            return CatalogCtxId::Host(root);
        }
        if let Some(&id) = self.catalog_ctx_ids.get(&digest) {
            return id;
        }
        let Ok(raw) = u32::try_from(self.catalog_ctx_digests.len()) else {
            return CatalogCtxId::EMPTY;
        };
        let id = CatalogCtxId::Manifest(raw);
        self.catalog_ctx_ids.insert(digest, id);
        self.catalog_ctx_digests.push(digest);
        id
    }

    pub(crate) fn catalogs(&self, root: PackageId) -> Option<&library::LoadedCatalogs> {
        self.catalogs.get(&root)
    }

    /// Current input revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Number of resident memo entries.
    pub fn memo_count(&self) -> usize {
        self.memos.len()
    }

    /// Number of persistent input identities allocated by the graph loader. Unlike
    /// derived queries these cannot be evicted while callers retain file IDs.
    pub fn graph_input_count(&self) -> usize {
        self.file_ids.len() + self.package_ids.len() + self.catalog_ctx_ids.len()
    }

    /// Raw source and resource bytes still held by all registered graph inputs,
    /// including packages no longer reachable from the last compiled root.
    pub fn graph_input_bytes(&self) -> usize {
        self.sources
            .values()
            .map(|(source, _)| source.len())
            .chain(
                self.packages
                    .values()
                    .flat_map(|(spec, _)| spec.resources.values().map(|bytes| bytes.len())),
            )
            .fold(0, usize::saturating_add)
    }

    /// Inspect one family of query counters.
    pub fn stats(&self, kind: QueryKind) -> QueryStats {
        self.stats.get(&kind).copied().unwrap_or_default()
    }

    /// Begin a new observation interval without invalidating results.
    pub fn reset_stats(&mut self) {
        self.stats.clear()
    }

    /// Retain at most this many of the most recently accessed entries.
    pub fn evict_lru(&mut self, retain: usize) {
        while self.memos.len() > retain {
            let Some((_, key)) = self.lru.pop_first() else {
                break;
            };
            self.memos.remove(&key);
            self.stats.entry(key.kind()).or_default().evictions += 1;
        }
    }

    /// Evicts all derived memoized caches while retaining all registered inputs
    /// (sources, manifests, packages, and file paths).
    pub fn evict_derived_caches(&mut self) {
        self.evict_lru(0);
    }

    fn request<T>(
        &mut self,
        run: impl FnOnce(&mut Self) -> Result<T, QueryError>,
    ) -> Result<T, QueryError> {
        self.with_request(run)
    }

    fn with_request<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        self.request_depth += 1;
        let result = run(self);
        self.request_depth -= 1;
        if self.request_depth == 0 {
            self.evict_lru(self.capacity);
        }
        result
    }

    fn verify_unchanged_libraries(&mut self, before: Revision, clean: &BTreeSet<PackageId>) {
        if clean.is_empty() {
            return;
        }
        for (&key, memo) in &mut self.memos {
            if memo.verified_at != before {
                continue;
            }
            let package = match key {
                MemoKey::PackageInCtx(_, package, _) => package,
                MemoKey::File(_, file)
                | MemoKey::FileInCtx(_, file, _)
                | MemoKey::Item(_, OwnerId { file, .. })
                | MemoKey::ItemInCtx(_, OwnerId { file, .. }, _) => {
                    let Some(manifest) = self.manifests.get(&file) else {
                        continue;
                    };
                    manifest.package()
                }
                MemoKey::Global(_) | MemoKey::Package(_, _) => continue,
            };
            if clean.contains(&package) {
                memo.verified_at = self.revision;
            }
        }
    }

    fn touch(&mut self, key: MemoKey) {
        if let Some(m) = self.memos.get_mut(&key) {
            self.lru.remove(&(m.used, key));
            self.clock += 1;
            m.used = self.clock;
            self.lru.insert((m.used, key));
        }
    }

    fn current(&mut self, key: MemoKey) -> Option<Value> {
        let m = self.memos.get(&key)?;
        if m.verified_at != self.revision {
            return None;
        }
        let value = m.value.clone();
        self.stats.entry(key.kind()).or_default().hits += 1;
        self.touch(key);
        Some(value)
    }

    fn resolve_dep_stamps(
        &self,
        edges: &[MemoKey],
    ) -> Result<Vec<(MemoKey, Revision)>, QueryError> {
        edges
            .iter()
            .map(|&k| {
                let stamp = match k {
                    MemoKey::Global(Q::MountProfile) => Some(self.mount_profile.1),
                    MemoKey::Global(Q::PackMod) => Some(self.pack_mod.1),
                    MemoKey::Global(Q::ControlCatalog) => Some(self.control_catalog.1),
                    MemoKey::Global(Q::HostTags) => Some(self.host_tags.1),
                    MemoKey::File(Q::Source, f) => self.sources.get(&f).map(|s| s.1),
                    MemoKey::File(Q::FilePath, f) => {
                        Some(self.file_paths.get(&f).map_or(0, |(_, rev)| *rev))
                    }
                    MemoKey::Package(Q::Package, p) => self.packages.get(&p).map(|p| p.1),
                    _ => self.memos.get(&k).map(|m| m.changed_at),
                };
                Ok((k, stamp.ok_or(QueryError::InconsistentValue)?))
            })
            .collect()
    }

    /// Reports whether `key` would actually invoke its compute closure given `edges`.
    fn needs_compute(&self, key: MemoKey, edges: &[MemoKey]) -> Result<bool, QueryError> {
        let Some(m) = self.memos.get(&key) else {
            return Ok(true);
        };
        if m.verified_at == self.revision {
            return Ok(false);
        }
        let projection = matches!(key.kind(), Q::Manifest | Q::Selection);
        if projection {
            return Ok(true);
        }
        let deps = self.resolve_dep_stamps(edges)?;
        Ok(m.deps != deps)
    }

    // Inputs to a stage are read before its execution. Dynamic edges are replaced in
    // full on every recomputation, so deleted imports are never verified by mistake.
    fn stage(
        &mut self,
        key: MemoKey,
        edges: &[MemoKey],
        compute: impl FnOnce(Option<&Value>) -> Result<Value, QueryError>,
    ) -> Result<Value, QueryError> {
        if let Some(v) = self.current(key) {
            return Ok(v);
        }
        let deps = self.resolve_dep_stamps(edges)?;
        let stats = self.stats.entry(key.kind()).or_default();
        let old = self.memos.get(&key);
        let projection = matches!(key.kind(), Q::Manifest | Q::Selection);
        let (value, changed_at) = if let Some(m) = old
            && m.deps == deps
            && !projection
        {
            stats.early_cutoffs += 1;
            (m.value.clone(), m.changed_at)
        } else {
            let next = compute(old.map(|m| &m.value))?;
            stats.recomputes += 1;
            if let Some(m) = old
                && m.value == next
            {
                stats.early_cutoffs += 1;
                (m.value.clone(), m.changed_at)
            } else {
                (next, self.revision)
            }
        };
        let used = old.map_or(0, |m| m.used);
        let (value, anchors) = if let Some(m) = old
            && m.changed_at == changed_at
            && !m.anchors.is_empty()
        {
            self.reproject(key, value, &m.anchors)
        } else {
            let anchors = self.diagnostic_anchors(&value);
            (value, anchors)
        };
        self.memos.insert(
            key,
            Memo {
                anchors,
                value: value.clone(),
                changed_at,
                verified_at: self.revision,
                used,
                deps,
            },
        );
        self.touch(key);
        Ok(value)
    }

    fn snapshot(&mut self, file: FileId) -> Result<Snapshot, QueryError> {
        let source = self
            .sources
            .get(&file)
            .ok_or(QueryError::MissingSource(file))?
            .0
            .clone();
        Ok(extract!(
            self.stage(
                MemoKey::File(Q::Parse, file),
                &[MemoKey::File(Q::Source, file)],
                |_| Ok(Value::Parse(Snapshot::parse(source)))
            )?,
            Parse
        ))
    }

    fn lower(&mut self, file: FileId) -> Result<Arc<Lowered>, QueryError> {
        if let Some(Value::Lower(lowered, _)) = self.current(MemoKey::File(Q::Lower, file)) {
            return Ok(lowered);
        }
        let snap = self.snapshot(file)?;
        let status = snap.status();
        if status != FrontendStatus::Valid {
            return Err(QueryError::Frontend(file, status));
        }
        let source = self
            .sources
            .get(&file)
            .ok_or(QueryError::MissingSource(file))?
            .0
            .clone();
        let value = self.stage(
            MemoKey::File(Q::Lower, file),
            &[MemoKey::File(Q::Parse, file)],
            |old| {
                let previous = match old {
                    Some(Value::Lower(prev, source)) => Some((prev.as_ref(), source.as_ref())),
                    _ => None,
                };
                let mut result = snap.lower(previous)?;
                if let Some((prev, _)) = previous
                    && let Some(hir) = Arc::get_mut(&mut result.hir)
                {
                    hir.reuse(&result.items, prev);
                }
                Ok(Value::Lower(Arc::new(result), source))
            },
        )?;
        match value {
            Value::Lower(result, _) => Ok(result),
            _ => Err(QueryError::InconsistentValue),
        }
    }

    fn items(&mut self, file: FileId) -> Result<Arc<ItemTree>, QueryError> {
        let l = self.lower(file)?;
        Ok(extract!(
            self.stage(
                MemoKey::File(Q::ItemTree, file),
                &[MemoKey::File(Q::Lower, file)],
                |_| Ok(Value::Items(l.items.clone()))
            )?,
            Items
        ))
    }

    fn bodies(&mut self, file: FileId) -> Result<Arc<HirModule>, QueryError> {
        let l = self.lower(file)?;
        Ok(extract!(
            self.stage(
                MemoKey::File(Q::Hir, file),
                &[MemoKey::File(Q::Lower, file)],
                |_| Ok(Value::Hir(l.hir.clone()))
            )?,
            Hir
        ))
    }

    fn manifest_bindings(
        &mut self,
        file: FileId,
    ) -> Result<(PackageId, Arc<[FileId]>), QueryError> {
        if let Some(Value::Bindings(package, targets)) =
            self.current(MemoKey::File(Q::Manifest, file))
        {
            return Ok((package, targets));
        }
        let tree = self.items(file)?;
        let pkg = self.package(file);
        let edges = tree
            .imports()
            .map(|(_, p)| {
                self.manifests
                    .get(&file)
                    .and_then(|m| m.paths.get(p))
                    .copied()
                    .ok_or_else(|| QueryError::MissingImport(file, p.to_owned()))
            })
            .collect::<Result<Arc<[_]>, _>>()?;
        match self.stage(
            MemoKey::File(Q::Manifest, file),
            &[MemoKey::File(Q::ItemTree, file)],
            |_| Ok(Value::Bindings(pkg, edges)),
        )? {
            Value::Bindings(p, b) => Ok((p, b)),
            _ => Err(QueryError::InconsistentValue),
        }
    }

    /// Strict declaration query.
    pub fn item_tree(&mut self, file: FileId) -> Result<Arc<ItemTree>, QueryError> {
        self.request(|db| db.items(file))
    }

    /// Strict typed body query.
    pub fn lower_hir(&mut self, file: FileId) -> Result<Arc<HirModule>, QueryError> {
        self.request(|db| db.bodies(file))
    }

    /// Locations always come from the current lowering.
    pub fn source_map(&mut self, file: FileId) -> Result<Arc<SourceMap>, QueryError> {
        self.request(|db| Ok(db.lower(file)?.source_map.clone()))
    }

    /// File-bound snapshot pairing `file` with its consistent `ItemTree`, `HirModule`, and `SourceMap`.
    pub fn module_snapshot(&mut self, file: FileId) -> Result<hir::ModuleSnapshot, QueryError> {
        self.request(|db| Ok(hir::ModuleSnapshot::new(file, db.lower(file)?)))
    }

    pub(super) fn editor_module_snapshot(
        &mut self,
        file: FileId,
    ) -> Result<hir::ModuleSnapshot, QueryError> {
        self.request(|db| {
            let snapshot = db.snapshot(file)?;
            let lowered = match snapshot.status() {
                FrontendStatus::Valid => db.lower(file)?,
                FrontendStatus::Recovered => Arc::new(snapshot.lower(None)?),
                status => return Err(QueryError::Frontend(file, status)),
            };
            Ok(hir::ModuleSnapshot::new(file, lowered))
        })
    }

    /// Resolve an owner-qualified record in its owning file's current revision,
    /// rejecting crossed files, removed declarations, and stale body revisions.
    pub fn resolve_qualified<T: hir::BodyRecord + Copy>(
        &mut self,
        key: hir::OwnerQualified<T>,
    ) -> Result<Option<T>, QueryError> {
        self.request(|db| {
            let snap = hir::ModuleSnapshot::new(key.owner.file, db.lower(key.owner.file)?);
            Ok(snap.resolve(key).copied())
        })
    }

    /// Resolve the current source span of an owner-qualified record in its owning file,
    /// tracking declaration shifts across insertions and rejecting stale or foreign handles.
    pub fn resolve_range<T: hir::Mapped + hir::BodyRecord>(
        &mut self,
        key: hir::OwnerQualified<T>,
    ) -> Result<Option<fret_syntax::TextRange>, QueryError> {
        self.request(|db| {
            let snap = hir::ModuleSnapshot::new(key.owner.file, db.lower(key.owner.file)?);
            Ok(snap.range(key))
        })
    }

    /// External interface including transitive contract dependencies.
    pub fn interface_hash(&mut self, file: FileId) -> Result<InterfaceHash, QueryError> {
        self.request(|db| db.interface_hash_inner(file))
    }

    fn interface_hash_inner(&mut self, file: FileId) -> Result<InterfaceHash, QueryError> {
        if let Some(value) = self.current(MemoKey::File(Q::InterfaceHash, file)) {
            return Ok(extract!(value, Interface));
        }
        let resolved = self.resolve(file)?;
        Ok(extract!(
            self.stage(
                MemoKey::File(Q::InterfaceHash, file),
                &[MemoKey::File(Q::Imports, file)],
                |_| Ok(Value::Interface(resolved.external()))
            )?,
            Interface
        ))
    }

    /// Summary including private local changes and selected imported contracts.
    pub fn module_summary(&mut self, file: FileId) -> Result<Arc<ModuleSummary>, QueryError> {
        self.request(|db| {
            if let Some(v) = db.current(MemoKey::File(Q::ModuleSummary, file)) {
                return Ok(extract!(v, Summary));
            }
            let r = db.resolve(file)?;
            let hir = db.bodies(file)?;
            Ok(extract!(
                db.stage(
                    MemoKey::File(Q::ModuleSummary, file),
                    &[MemoKey::File(Q::Imports, file), MemoKey::File(Q::Hir, file)],
                    |_| Ok(Value::Summary(Arc::new(ModuleSummary {
                        interface: r.external(),
                        package_surface: r.package(),
                        imports: r.direct.clone(),
                        nodes: hir.bodies().iter().map(|b| b.as_ref().nodes().len()).sum(),
                        contents: hir
                            .bodies()
                            .iter()
                            .map(|b| b.as_ref().fingerprint())
                            .collect()
                    })))
                )?,
                Summary
            ))
        })
    }

    fn package(&self, f: FileId) -> PackageId {
        self.manifests
            .get(&f)
            .map_or(PackageId::default(), Manifest::package)
    }

    fn resolve(&mut self, root: FileId) -> Result<Arc<Resolved>, QueryError> {
        enum Task {
            Visit(FileId),
            Finish(FileId, Arc<ItemTree>, Arc<[FileId]>),
        }
        let mut done = BTreeMap::new();
        let mut active = BTreeMap::new();
        let mut path = Vec::new();
        let mut work = vec![Task::Visit(root)];
        while let Some(task) = work.pop() {
            match task {
                Task::Visit(f) => {
                    if done.contains_key(&f) {
                        continue;
                    }
                    if let Some(v) = self.current(MemoKey::File(Q::Imports, f)) {
                        done.insert(f, extract!(v, Resolved));
                        continue;
                    }
                    if let Some(&start) = active.get(&f) {
                        path.push((Q::Imports, f));
                        return Err(QueryError::Cycle(path[start..].to_vec()));
                    }
                    active.insert(f, path.len());
                    path.push((Q::Imports, f));
                    let tree = self.items(f)?;
                    let (_, targets) = self.manifest_bindings(f)?;
                    work.push(Task::Finish(f, tree, targets.clone()));
                    work.extend(targets.iter().rev().copied().map(Task::Visit));
                }
                Task::Finish(f, tree, targets) => {
                    active.remove(&f);
                    path.pop();
                    let mut reads =
                        vec![MemoKey::File(Q::Manifest, f), MemoKey::File(Q::ItemTree, f)];
                    let mut selected = Selection::new(f, self.package(f));
                    let evaluated: BTreeSet<_> = tree
                        .items()
                        .iter()
                        .flat_map(|(_, h)| tree.references(h.inputs.value_references))
                        .filter_map(|(name, value)| {
                            (value == hir::ReferenceKind::Evaluation).then_some(name)
                        })
                        .collect();
                    for ((id, _), &dep) in tree.imports().zip(targets.iter()) {
                        reads.push(MemoKey::File(Q::Imports, dep));
                        let upstream = done.get(&dep).ok_or(QueryError::InconsistentValue)?;
                        selected.add(&tree, id, dep, upstream, &evaluated)?;
                    }
                    let selected = extract!(
                        self.stage(MemoKey::File(Q::Selection, f), &reads, |_| Ok(
                            Value::Selected(Arc::new(selected))
                        ))?,
                        Selected
                    );
                    let resolved = extract!(
                        self.stage(
                            MemoKey::File(Q::Imports, f),
                            &[
                                MemoKey::File(Q::Selection, f),
                                MemoKey::File(Q::ItemTree, f)
                            ],
                            |_| Ok(Value::Resolved(Arc::new(Resolved::build(
                                f, &tree, &selected
                            ))))
                        )?,
                        Resolved
                    );
                    self.stage(
                        MemoKey::File(Q::InterfaceHash, f),
                        &[MemoKey::File(Q::Imports, f)],
                        |_| Ok(Value::Interface(resolved.external())),
                    )?;
                    done.insert(f, resolved);
                }
            }
        }
        done.remove(&root).ok_or(QueryError::InconsistentValue)
    }
}
