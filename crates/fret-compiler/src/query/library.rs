//! Immutable [`CompiledLibrary`] artifacts and HIR-only package graph loading on [`QueryDb`].

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

use super::{
    FileId, Inputs, Manifest, MemoKey, PackageId, PackageSpec, QueryDb, QueryError, QueryKind as Q,
    Value, extract,
};
use crate::model::Taint;
use crate::sema::component::canonical_nominal_id;
use crate::{
    Blake3Hasher, CompilerDiagnostic, DependencySpec, LOCKFILE_FILENAME, MANIFEST_FILENAME,
    PackageFs, PackageManifest, PackageResolution, PackageRole, PublicTypeGraph, SemVer,
    SemVerRange, Severity, SlotContract, WorkspaceManifest,
    hir::{ItemKind, OwnerId},
    manifest::{ManifestLints, parse_manifest_tracked, valid_path},
    normalize_contained_path, parse_semver,
    sema::{
        ComponentSummary, ComponentTaintSummary, EnumSummary, EventFieldSummary, FnParamSummary,
        ModuleItemTable, ModuleScope, ParamSummary, ResolvedBinding, ResolvedSymbol, StructSummary,
        ThemeSummary, TokenSchemaSummary, sort_dedup_diagnostics,
    },
};

/// Canonical public symbol exported from a package facade or namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PublicExportSymbol {
    /// Exported component declaration (detailed contract in [`CompiledLibrary::components`]).
    Component {
        /// Defining declaration identity.
        owner: OwnerId,
        /// Owning package identity.
        package: PackageId,
        /// Generic type parameter count.
        type_parameters: usize,
        /// Named component parameters.
        parameters: BTreeMap<String, ParamSummary>,
        /// Read-only `out` ports.
        outputs: BTreeMap<String, String>,
        /// Declared and forwarded events.
        events: BTreeMap<String, Vec<EventFieldSummary>>,
        /// Effective slot contracts.
        slots: BTreeMap<String, SlotContract>,
        /// Declared and forwarded parts with capability masks.
        parts: BTreeMap<String, u8>,
        /// Optional `...root` capability mask.
        root_capability_mask: Option<u8>,
        /// Whether the component produces exactly one flow root.
        single_flow_root: bool,
        /// Root slot name if the single flow root is a slot.
        root_slot: Option<String>,
        /// Terminal native tag for `...root` forwarding, if any.
        forwarded_root_tag: Option<String>,
        /// Canonical wrapped controller tag, if declared via `wraps headless::*`.
        wraps_controller: Option<String>,
    },
    /// Exported module namespace (`export import "..." as ns`).
    Namespace {
        /// Imported file backing the namespace.
        file: FileId,
        /// Key into [`CompiledLibrary::namespaces`].
        module: String,
    },
    /// Reference to a nominal declaration (`struct`, `enum`, or `tokens`).
    Nominal {
        /// Canonical nominal identifier in [`CompiledLibrary::nominal_types`].
        id: String,
        /// Defining declaration identity.
        owner: OwnerId,
        /// Declaration kind (`Struct`, `Enum`, or `Tokens`).
        kind: ItemKind,
    },
    /// Exported `type` alias.
    TypeAlias {
        /// Defining declaration identity.
        owner: OwnerId,
        /// Generic type parameter count.
        type_parameters: usize,
        /// Resolved aliased type label.
        target: String,
    },
    /// Exported pure `fn`.
    Function {
        /// Defining declaration identity.
        owner: OwnerId,
        /// Generic type parameter count.
        type_parameters: usize,
        /// Ordered parameters.
        parameters: Vec<FnParamSummary>,
        /// Resolved return type label.
        returns: String,
    },
    /// Exported `const`.
    Constant {
        /// Defining declaration identity.
        owner: OwnerId,
        /// Resolved type label.
        ty: String,
        /// Taint classification.
        taint: Taint,
    },
    /// Exported `context`.
    Context {
        /// Defining declaration identity.
        owner: OwnerId,
        /// Resolved type label.
        ty: String,
        /// Taint classification.
        taint: Taint,
        /// Whether a default expression is declared.
        has_default: bool,
    },
    /// Exported `theme`.
    Theme {
        /// Defining declaration identity.
        owner: OwnerId,
        /// Target token schema name.
        schema: String,
        /// Whether annotated with `@high_contrast`.
        is_high_contrast: bool,
    },
    /// Exported `skin`.
    Skin {
        /// Defining declaration identity.
        owner: OwnerId,
        /// Ordered skin parameters.
        parameters: Vec<FnParamSummary>,
        /// Root style capability mask.
        root_caps: u8,
        /// Named part style capability masks.
        part_caps: BTreeMap<String, u8>,
    },
    /// Other exported item (`keyframes`, `keymap`, `state`, `computed`, etc.).
    Other {
        /// Defining declaration identity.
        owner: OwnerId,
        /// Declaration kind.
        kind: ItemKind,
    },
}

/// Nominal declaration definition stored in [`CompiledLibrary::nominal_types`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PublicNominalDef {
    /// Struct nominal definition.
    Struct(StructSummary),
    /// Enum nominal definition.
    Enum(EnumSummary),
    /// Token schema nominal definition.
    Tokens(TokenSchemaSummary),
}

/// Immutable compiled package artifact produced by [`QueryDb::compiled_library`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CompiledLibrary {
    /// Session package identity.
    pub package_id: PackageId,
    /// Declared package name.
    pub package_name: String,
    /// Package role.
    pub role: PackageRole,
    /// Public facade symbols keyed by manifest export subpath (`"."`, `"./sub"`, ...).
    pub exports: BTreeMap<String, BTreeMap<String, PublicExportSymbol>>,
    /// Exported namespace member tables keyed by canonical namespace module key.
    pub namespaces: BTreeMap<String, BTreeMap<String, PublicExportSymbol>>,
    /// Nominal declarations indexed by canonical nominal ID.
    pub nominal_types: BTreeMap<String, PublicNominalDef>,
    /// Public type graph for exported component ports.
    pub type_graph: PublicTypeGraph,
    /// All package components (plus re-exported dependency components) in canonical `OwnerId` order.
    pub components: BTreeMap<OwnerId, Arc<ComponentSummary>>,
    /// Token schemas defined in this package in canonical `OwnerId` order.
    pub tokens: BTreeMap<OwnerId, TokenSchemaSummary>,
    /// Themes defined in this package in canonical `OwnerId` order.
    pub themes: BTreeMap<OwnerId, ThemeSummary>,
    /// Per-component `Secret<T>` taint summary map in canonical `OwnerId` order.
    pub taint_map: BTreeMap<OwnerId, ComponentTaintSummary>,
    /// All semantic and taint diagnostics in deterministic `(path, span, code, message)` order.
    pub diagnostics: Vec<CompilerDiagnostic>,
    /// Deterministic 64-bit structural digest (first 8 bytes of [`Self::digest`]).
    pub digest_u64: u64,
    /// Deterministic 256-bit BLAKE3 structural digest.
    pub digest: [u8; 32],
}

impl CompiledLibrary {
    /// Looks up a component summary by manifest export path (`"."`, `"./sub"`) and visible
    /// (possibly `ns::`-qualified) name.
    pub fn entry(&self, export_path: &str, name: &str) -> Option<&ComponentSummary> {
        let symbol = self.lookup_symbol(export_path, name)?;
        match symbol {
            PublicExportSymbol::Component { owner, .. } => {
                self.components.get(owner).map(Arc::as_ref)
            }
            _ => None,
        }
    }

    /// Looks up any exported symbol by manifest export path and visible (possibly `ns::`-qualified) name.
    pub fn lookup_symbol(&self, export_path: &str, name: &str) -> Option<&PublicExportSymbol> {
        let mut table = self.exports.get(export_path)?;
        let mut segments = name.split("::").peekable();
        while let Some(seg) = segments.next() {
            let sym = table.get(seg)?;
            if segments.peek().is_none() {
                return Some(sym);
            }
            let PublicExportSymbol::Namespace { module, .. } = sym else {
                return None;
            };
            table = self.namespaces.get(module)?;
        }
        None
    }

    /// Looks up a component summary directly by its [`OwnerId`].
    pub fn component(&self, owner: OwnerId) -> Option<&ComponentSummary> {
        self.components.get(&owner).map(Arc::as_ref)
    }

    /// Iterates all exported component names (including `ns::`-qualified aliases) across all export paths.
    pub fn facade_components(&self) -> Vec<(String, String, &ComponentSummary)> {
        let mut out = Vec::new();
        for (export_path, bindings) in &self.exports {
            let mut visited_ns = BTreeSet::new();
            self.collect_facade_components(export_path, "", bindings, &mut visited_ns, &mut out);
        }
        out
    }

    fn collect_facade_components<'a>(
        &'a self,
        export_path: &str,
        prefix: &str,
        bindings: &'a BTreeMap<String, PublicExportSymbol>,
        visited_ns: &mut BTreeSet<String>,
        out: &mut Vec<(String, String, &'a ComponentSummary)>,
    ) {
        for (name, sym) in bindings {
            let full = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}::{name}")
            };
            match sym {
                PublicExportSymbol::Component { owner, .. } => {
                    if let Some(summary) = self.components.get(owner) {
                        out.push((export_path.to_owned(), full, summary.as_ref()));
                    }
                }
                PublicExportSymbol::Namespace { module, .. }
                    if visited_ns.insert(module.clone()) =>
                {
                    if let Some(ns_bindings) = self.namespaces.get(module) {
                        self.collect_facade_components(
                            export_path,
                            &full,
                            ns_bindings,
                            visited_ns,
                            out,
                        );
                    }
                    visited_ns.remove(module);
                }
                _ => {}
            }
        }
    }

    /// Returns true if any diagnostic has [`Severity::Error`].
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }
}

/// Checked library graphs with stable file and package identities. Share this value by
/// reference or Arc, then create a private worker for each independent compilation.
/// Source and manifest changes require a new snapshot. Assets referenced at link time
/// still come from the worker's provider. Different root catalogs may require new checks.
#[derive(Debug)]
pub struct SharedCompiledLibraries {
    db: QueryDb,
}

#[derive(Debug)]
pub(super) struct FrozenPackage {
    library: Arc<CompiledLibrary>,
    manifest: Arc<PackageManifest>,
    dependencies: BTreeMap<String, String>,
    diagnostics: Vec<CompilerDiagnostic>,
}

impl SharedCompiledLibraries {
    /// Loads library roots and their transitive dependencies in one identity space.
    pub fn compile(
        fs: &dyn PackageFs,
        roots: &[&str],
        workspace: Option<&WorkspaceManifest>,
    ) -> Result<Self, QueryError> {
        Self::compile_with_host_tags(fs, roots, workspace, &[])
    }

    /// Checks the entire library graph with the host's registered tags. Pass the
    /// same tags to each worker's [`QueryDb::compile_package_output`] to reuse the checks.
    pub fn compile_with_host_tags(
        fs: &dyn PackageFs,
        roots: &[&str],
        workspace: Option<&WorkspaceManifest>,
        host_tags: &[&str],
    ) -> Result<Self, QueryError> {
        let mut db = QueryDb::new(usize::MAX);
        db.set_host_tags(host_tags.iter().map(|tag| (*tag).to_owned()).collect());
        let mut warnings = BTreeMap::new();
        for root in roots {
            let project = db.load_package_graph(fs, root, workspace)?;
            for path in project.packages_by_root.keys() {
                let manifest = join_path(path, MANIFEST_FILENAME);
                warnings.insert(
                    path.clone(),
                    project.load_diagnostics[..project
                        .catalog_start
                        .unwrap_or(project.load_diagnostics.len())]
                        .iter()
                        .filter(|d| d.path == manifest)
                        .cloned()
                        .collect::<Vec<_>>(),
                );
            }
        }
        let mut shared = BTreeMap::new();
        for (path, diagnostics) in warnings {
            let id = db.package_ids[&path];
            let manifest = db.packages[&id]
                .0
                .manifest
                .clone()
                .ok_or(QueryError::MissingPackage(id))?;
            if manifest.role != PackageRole::Library {
                return Err(QueryError::PackageLoad(vec![CompilerDiagnostic::error(
                    "E507",
                    join_path(&path, MANIFEST_FILENAME),
                    None,
                    "shared package must have role 'library'",
                )]));
            }
            let ctx = db.catalog_ctx_for_root(id);
            let library = db.compiled_library_inner(id, ctx)?;
            db.package_errors_inner(id, ctx)?;
            for file in db.packages[&id].0.files.keys().copied().collect::<Vec<_>>() {
                db.module_semantics_inner(file, ctx)?;
                db.interface_hash_inner(file)?;
            }
            let dependencies = db.packages[&id]
                .0
                .dependencies
                .iter()
                .map(|(name, dep)| (name.clone(), db.packages[dep].0.root.clone()))
                .collect();
            shared.insert(
                path,
                FrozenPackage {
                    library,
                    manifest,
                    dependencies,
                    diagnostics,
                },
            );
        }
        // Workers compose new root views from the retained per-package catalogs.
        db.catalogs.clear();
        db.shared = Arc::new(shared);
        db.capacity = db.memos.len().saturating_add(65_536);
        db.reset_stats();
        Ok(Self { db })
    }

    /// Returns the checked artifact by normalized package root.
    pub fn get(&self, root: &str) -> Option<&Arc<CompiledLibrary>> {
        let root = normalize_path("", root, |_| false)?;
        Some(&self.db.shared.get(&root)?.library)
    }

    /// Copies mutable query bookkeeping while sharing syntax, HIR and semantic values.
    pub fn worker(&self) -> QueryDb {
        self.db.clone()
    }
}

/// Handle returned by [`QueryDb::load_package_graph`] mapping loaded packages and files
/// to their deterministic session identities.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadedProject {
    /// Root package identity.
    pub root: PackageId,
    /// All loaded packages mapped from normalized package root directory to [`PackageId`].
    pub packages_by_root: BTreeMap<String, PackageId>,
    /// All loaded packages mapped from package name to [`PackageId`].
    pub packages_by_name: BTreeMap<String, PackageId>,
    /// All loaded source files mapped from normalized path to [`FileId`].
    pub files_by_path: BTreeMap<String, FileId>,
    /// Manifest or loading warnings/diagnostics collected during package discovery.
    pub load_diagnostics: Vec<CompilerDiagnostic>,
    // Successful loads can only have lint diagnostics before dependency discovery.
    pub(super) root_lints: ManifestLints,
    pub(super) root_diagnostics_end: usize,
    // Catalog diagnostics are refreshed when an already loaded dependency changes.
    catalog_start: Option<usize>,
}

#[derive(Clone)]
pub(crate) struct LoadedCatalogs {
    catalogs: Arc<crate::catalog::PackageCatalogs>,
    indices: BTreeMap<PackageId, usize>,
}

impl LoadedCatalogs {
    pub(super) fn set_globals(
        &mut self,
        supplied: Option<&crate::catalog::ControlCatalog>,
        tags: &[String],
    ) {
        Arc::make_mut(&mut self.catalogs).set_globals(supplied, tags);
    }

    pub(super) fn contains(&self, package: PackageId) -> bool {
        self.indices.contains_key(&package)
    }

    pub(super) fn root_manifest_digest(&self) -> Option<[u8; 32]> {
        self.catalogs.root_manifest_digest()
    }
}

impl std::fmt::Debug for LoadedCatalogs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedCatalogs")
            .field("indices", &self.indices)
            .finish_non_exhaustive()
    }
}

impl LoadedCatalogs {
    pub(crate) fn get(
        &self,
        package: PackageId,
    ) -> Option<(&crate::catalog::PackageCatalogs, usize)> {
        Some((&self.catalogs, *self.indices.get(&package)?))
    }
}

#[cfg(test)]
impl Inputs {
    pub(crate) fn catalogs<'a>(
        &self,
        db: &'a QueryDb,
        root: PackageId,
    ) -> Option<&'a LoadedCatalogs> {
        if !self.specs.contains_key(&root) {
            return None;
        }
        db.catalogs(root)
    }

    pub(crate) fn host_tags<'a>(&self, db: &'a QueryDb) -> &'a [String] {
        db.host_tags()
    }
}

impl QueryDb {
    /// Loads a package manifest graph and all reachable `.fret` modules through Arena HIR.
    pub fn load_package_graph(
        &mut self,
        fs: &dyn PackageFs,
        package_root: &str,
        workspace: Option<&WorkspaceManifest>,
    ) -> Result<LoadedProject, QueryError> {
        self.load_graph(
            fs,
            package_root,
            workspace,
            &crate::CompileOptions::default(),
        )
    }

    fn load_graph(
        &mut self,
        fs: &dyn PackageFs,
        package_root: &str,
        workspace: Option<&WorkspaceManifest>,
        options: &crate::CompileOptions,
    ) -> Result<LoadedProject, QueryError> {
        let mut project = PackageGraphLoader::new(
            fs,
            package_root,
            workspace,
            false,
            options,
            Arc::clone(&self.shared),
        )?
        .load(self, false, options.projected_library_entry)?;
        let mut changed = BTreeSet::new();
        for (path, &pkg) in &project.packages_by_root {
            if self.shared.contains_key(path) {
                continue;
            }
            let manifest = self
                .package_spec(pkg)
                .and_then(|spec| spec.manifest.as_deref())
                .ok_or(QueryError::MissingPackage(pkg))?;
            let catalog = crate::catalog::ControlCatalog::load(fs, path, manifest);
            let digest = catalog.as_ref().ok().map(|c| c.digest());
            if let Some(previous) = self.package_catalogs.insert(pkg, catalog)
                && previous.as_ref().ok().map(|c| c.digest()) != digest
            {
                changed.insert(pkg);
            }
        }
        if !changed.is_empty() {
            self.catalogs
                .retain(|_, view| !changed.iter().any(|&pkg| view.contains(pkg)));
            self.revision += 1;
            self.control_catalog.1 = self.revision;
        }
        project.catalog_start = Some(project.load_diagnostics.len());
        self.append_catalog_diagnostics(project.root, &mut project.load_diagnostics);
        Ok(project)
    }

    /// Loads a package graph and records all host options used by package compilation.
    pub fn load_package_graph_with_options(
        &mut self,
        fs: &dyn PackageFs,
        package_root: &str,
        workspace: Option<&WorkspaceManifest>,
        options: &crate::CompileOptions,
        catalog: Option<crate::catalog::ControlCatalog>,
        host_tags: &[&str],
    ) -> Result<LoadedProject, QueryError> {
        let crate::CompileOptions {
            mount_profile,
            pack_mod,
            projected_library_entry: _,
            lints: _,
        } = *options;
        self.set_mount_profile(mount_profile);
        self.set_pack_mod(pack_mod);
        self.set_control_catalog(catalog);
        self.set_host_tags(host_tags.iter().map(|tag| (*tag).to_owned()).collect());
        self.load_graph(fs, package_root, workspace, options)
    }

    // Root first, then normalized dependency paths, independent of session history.
    pub(super) fn package_order(&self, root: PackageId) -> Result<Vec<PackageId>, QueryError> {
        let mut pending = vec![root];
        let mut seen = BTreeSet::new();
        let mut packages = Vec::new();
        while let Some(pkg) = pending.pop() {
            if !seen.insert(pkg) {
                continue;
            }
            let spec = self
                .package_spec(pkg)
                .ok_or(QueryError::MissingPackage(pkg))?;
            pending.extend(spec.dependencies.values().copied().chain(spec.mod_target));
            packages.push(pkg);
        }
        packages[1..].sort_unstable_by_key(|pkg| &self.packages[pkg].0.root);
        Ok(packages)
    }

    fn append_catalog_diagnostics(&self, root: PackageId, out: &mut Vec<CompilerDiagnostic>) {
        if let Ok(packages) = self.package_order(root) {
            for pkg in packages {
                if (pkg != root || self.control_catalog.0.is_none())
                    && let Some(Err(diag)) = self.package_catalogs.get(&pkg)
                {
                    out.push(diag.clone());
                }
            }
        }
    }

    pub(super) fn load_diagnostics(&self, project: &LoadedProject) -> Vec<CompilerDiagnostic> {
        let mut diagnostics = project.load_diagnostics.clone();
        if let Some(start) = project.catalog_start {
            diagnostics.truncate(start);
            self.append_catalog_diagnostics(project.root, &mut diagnostics);
        }
        diagnostics
    }

    pub(super) fn ensure_catalog_view(&mut self, root: PackageId) {
        if self.catalogs.contains_key(&root) || !self.package_catalogs.contains_key(&root) {
            return;
        }
        let Ok(packages) = self.package_order(root) else {
            return;
        };
        let catalogs = packages
            .iter()
            .map(|pkg| {
                self.package_catalogs
                    .get(pkg)
                    .and_then(|catalog| catalog.as_ref().ok())
                    .cloned()
                    .unwrap_or_default()
            })
            .collect();
        let indices = packages
            .into_iter()
            .enumerate()
            .map(|(i, pkg)| (pkg, i))
            .collect();
        self.catalogs.insert(
            root,
            LoadedCatalogs {
                catalogs: Arc::new(crate::catalog::PackageCatalogs::compose(
                    catalogs,
                    self.control_catalog.0.as_ref(),
                    &self.host_tags.0,
                )),
                indices,
            },
        );
    }

    pub(crate) fn editor_inputs(
        fs: &dyn PackageFs,
        package_root: &str,
    ) -> Option<(Inputs, PackageId)> {
        let mut db = Self::new(4096);
        let project = PackageGraphLoader::new(
            fs,
            package_root,
            None,
            false,
            &Default::default(),
            Arc::default(),
        )
        .ok()?
        .load(&mut db, true, false)
        .ok()?;
        let mut inputs = Inputs::default();
        for &package in project.packages_by_root.values() {
            inputs
                .specs
                .insert(package, db.package_spec(package)?.clone());
        }
        let files: Vec<_> = project.files_by_path.values().copied().collect();
        let indices: BTreeMap<_, _> = files
            .iter()
            .enumerate()
            .map(|(index, &file)| (file, index))
            .collect();
        for &file in &files {
            if let Ok(snapshot) = db.editor_module_snapshot(file) {
                inputs.paths.insert(file, db.file_path(file));
                inputs.snapshots.insert(file, snapshot);
            }
        }
        let edges: Vec<Vec<_>> = files
            .iter()
            .map(|file| {
                db.manifests
                    .get(file)
                    .into_iter()
                    .flat_map(|manifest| manifest.paths().values())
                    .filter_map(|target| indices.get(target).copied())
                    .collect()
            })
            .collect();
        let order = dependency_order(&edges, true).ok()?;
        for index in order {
            let file = files[index];
            let Some(snapshot) = inputs.snapshots.get(&file) else {
                continue;
            };
            let Some(manifest) = db.manifests.get(&file) else {
                continue;
            };
            let mut direct = BTreeMap::new();
            let mut upstream = BTreeMap::new();
            for (name, &target) in manifest.paths() {
                if let Some(scope) = inputs.scopes.get(&target) {
                    direct.insert(name.clone(), target);
                    upstream.insert(target, Arc::clone(scope));
                }
            }
            let scope = crate::sema::resolve::build_module_scope(
                file,
                manifest.package(),
                &inputs.paths[&file],
                snapshot,
                &direct,
                &upstream,
            );
            inputs.scopes.insert(file, Arc::new(scope));
        }
        Some((inputs, project.root))
    }

    /// Compiles and returns the immutable [`CompiledLibrary`] for `package`, memoized on
    /// `QueryDb` with full demand-driven early cutoff.
    pub fn compiled_library(
        &mut self,
        package: PackageId,
    ) -> Result<Arc<CompiledLibrary>, QueryError> {
        self.request(|db| {
            let ctx = db.catalog_ctx_for_root(package);
            db.compiled_library_inner(package, ctx)
        })
    }

    /// Compiles and returns immutable [`CompiledLibrary`] artifacts for every package in
    /// `packages`, in canonical `PackageId` order.
    pub fn compiled_workspace(
        &mut self,
        packages: &[PackageId],
    ) -> Result<BTreeMap<PackageId, Arc<CompiledLibrary>>, QueryError> {
        self.request(|db| {
            let mut out = BTreeMap::new();
            let mut sorted: Vec<PackageId> = packages.to_vec();
            sorted.sort();
            sorted.dedup();
            for pkg in sorted {
                let ctx = db.catalog_ctx_for_root(pkg);
                out.insert(pkg, db.compiled_library_inner(pkg, ctx)?);
            }
            Ok(out)
        })
    }

    pub(super) fn compiled_library_inner(
        &mut self,
        package: PackageId,
        ctx: super::CatalogCtxId,
    ) -> Result<Arc<CompiledLibrary>, QueryError> {
        let key = MemoKey::PackageInCtx(Q::CompiledLibrary, package, ctx);
        if let Some(v) = self.current(key) {
            return Ok(extract!(v, CompiledLib));
        }
        let spec = self
            .packages
            .get(&package)
            .map(|(spec, _)| spec.clone())
            .ok_or(QueryError::MissingPackage(package))?;

        let mut edges = vec![MemoKey::Package(Q::Package, package)];
        let mut pkg_scopes: BTreeMap<FileId, Arc<ModuleScope>> = BTreeMap::new();
        let mut pkg_tables: BTreeMap<FileId, Arc<ModuleItemTable>> = BTreeMap::new();
        let mut pkg_non_comp_diags: BTreeMap<FileId, Arc<[CompilerDiagnostic]>> = BTreeMap::new();
        let mut components: BTreeMap<OwnerId, Arc<ComponentSummary>> = BTreeMap::new();

        // 1. Evaluate every module owned by this package.
        for &file in spec.files.keys() {
            let scope = self.module_scope_inner(file)?;
            let table = self.module_item_table_inner(file)?;
            let non_comp = self.module_non_component_diagnostics_inner(file, ctx)?;
            edges.push(MemoKey::File(Q::FilePath, file));
            edges.push(MemoKey::File(Q::ModuleScope, file));
            edges.push(MemoKey::File(Q::ModuleItemTable, file));
            edges.push(MemoKey::FileInCtx(Q::ModuleDiagnostics, file, ctx));
            let tree = self.items(file)?;
            let mut comp_owners: Vec<OwnerId> = tree
                .items()
                .iter()
                .filter_map(|(_, h)| {
                    (h.import.is_none() && h.key.kind == ItemKind::Component)
                        .then_some(OwnerId::new(file, h.key))
                })
                .collect();
            comp_owners.sort();
            for owner in comp_owners {
                let summary = self.component_summary_inner(owner, ctx)?;
                edges.push(MemoKey::ItemInCtx(Q::ComponentSummary, owner, ctx));
                components.insert(owner, summary);
            }
            pkg_scopes.insert(file, scope);
            pkg_tables.insert(file, table);
            pkg_non_comp_diags.insert(file, non_comp);
        }

        // 2. Discover any re-exported external symbols/components reachable from this package's facades.
        let mut facade_roots: BTreeMap<String, FileId> = spec.exports.clone();
        if spec.role == PackageRole::App
            && let Some(entry) = spec.entry
        {
            facade_roots.entry(".".to_owned()).or_insert(entry);
        }
        let mut extra_files = BTreeSet::new();
        let mut extra_components = BTreeSet::new();
        let mut visited_ns_files = BTreeSet::new();
        let mut binding_stack: Vec<ResolvedBinding> = Vec::new();
        for &root_file in facade_roots.values() {
            let scope = if let Some(s) = pkg_scopes.get(&root_file) {
                s.clone()
            } else {
                let s = self.module_scope_inner(root_file)?;
                edges.push(MemoKey::File(Q::FilePath, root_file));
                edges.push(MemoKey::File(Q::ModuleScope, root_file));
                pkg_scopes.insert(root_file, s.clone());
                s
            };
            // For App entry fallback when `.` is not in explicit `[exports]`, expose public exports
            // (and local components if no explicit exports).
            let use_local_fallback = spec.role == PackageRole::App
                && !spec.exports.contains_key(".")
                && spec.entry == Some(root_file);
            if use_local_fallback {
                for b in scope.public_surface.values() {
                    binding_stack.push(b.clone());
                }
                for b in scope.local.values() {
                    if let ResolvedBinding::Symbol(sym) = b
                        && sym.kind == ItemKind::Component
                        && sym.owner.file == root_file
                    {
                        binding_stack.push(b.clone());
                    }
                }
            } else {
                for b in scope.public_surface.values() {
                    binding_stack.push(b.clone());
                }
            }
        }
        while let Some(binding) = binding_stack.pop() {
            match binding {
                ResolvedBinding::Symbol(sym) => {
                    if sym.kind == ItemKind::Component {
                        if !components.contains_key(&sym.owner) {
                            extra_components.insert(sym.owner);
                        }
                    } else if !pkg_tables.contains_key(&sym.owner.file) {
                        extra_files.insert(sym.owner.file);
                    }
                }
                ResolvedBinding::Namespace(ns) => {
                    if visited_ns_files.insert(ns.file) {
                        for member in ns.members.values() {
                            binding_stack.push(member.clone());
                        }
                    }
                }
            }
        }
        for &ns_file in &visited_ns_files {
            edges.push(MemoKey::File(Q::FilePath, ns_file));
        }
        for file in extra_files {
            let table = self.module_item_table_inner(file)?;
            edges.push(MemoKey::File(Q::FilePath, file));
            edges.push(MemoKey::File(Q::ModuleItemTable, file));
            pkg_tables.insert(file, table);
        }
        for owner in extra_components {
            let summary = self.component_summary_inner(owner, ctx)?;
            edges.push(MemoKey::ItemInCtx(Q::ComponentSummary, owner, ctx));
            components.insert(owner, summary);
        }

        // Port types may originate in a third module behind a re-export.
        let mut pending: Vec<_> = components.keys().map(|o| o.file).collect();
        let mut visited = BTreeSet::new();
        while let Some(file) = pending.pop() {
            if !visited.insert(file) {
                continue;
            }
            let scope = self.module_scope_inner(file)?;
            pending.extend(scope.direct_imports.values().copied());
            if let std::collections::btree_map::Entry::Vacant(entry) = pkg_tables.entry(file) {
                entry.insert(self.module_item_table_inner(file)?);
                edges.push(MemoKey::File(Q::ModuleItemTable, file));
            }
        }
        let mut precomputed = None;
        if self.needs_compute(key, &edges)? {
            let inputs = LibraryInputs {
                package,
                spec: &spec,
                facade_roots: &facade_roots,
                scopes: &pkg_scopes,
                tables: &pkg_tables,
                non_comp_diags: &pkg_non_comp_diags,
                components: &components,
            };
            precomputed = Some(Arc::new(self.assemble_compiled_library(&inputs)));
        }

        Ok(extract!(
            self.stage(key, &edges, |_| {
                Ok(Value::CompiledLib(
                    precomputed.take().ok_or(QueryError::InconsistentValue)?,
                ))
            })?,
            CompiledLib
        ))
    }

    pub(super) fn package_errors_inner(
        &mut self,
        package: PackageId,
        ctx: super::CatalogCtxId,
    ) -> Result<Arc<[CompilerDiagnostic]>, QueryError> {
        let key = MemoKey::PackageInCtx(Q::PackageErrors, package, ctx);
        if let Some(v) = self.current(key) {
            return Ok(extract!(v, ModuleDiagnostics));
        }
        let lib = self.compiled_library_inner(package, ctx)?;
        Ok(extract!(
            self.stage(
                key,
                &[MemoKey::PackageInCtx(Q::CompiledLibrary, package, ctx)],
                |_| {
                    let errors: Vec<_> = lib
                        .diagnostics
                        .iter()
                        .filter(|d| d.severity == Severity::Error)
                        .cloned()
                        .collect();
                    Ok(Value::ModuleDiagnostics(Arc::from(errors)))
                }
            )?,
            ModuleDiagnostics
        ))
    }

    fn assemble_compiled_library(&self, inputs: &LibraryInputs<'_>) -> CompiledLibrary {
        let package = inputs.package;
        let spec = inputs.spec;
        let facade_roots = inputs.facade_roots;
        let scopes = inputs.scopes;
        let tables = inputs.tables;
        let non_comp_diags = inputs.non_comp_diags;
        let components = inputs.components;
        let mut exports = BTreeMap::new();
        let mut namespaces = BTreeMap::new();
        let mut nominal_types = BTreeMap::new();
        let mut type_graph = PublicTypeGraph::default();
        for component in components.values() {
            type_graph.nodes.extend(component.type_graph.nodes.clone());
        }
        let referenced: BTreeSet<_> = type_graph
            .nodes
            .values()
            .filter_map(|node| match node {
                crate::PublicType::Nominal { declaration, .. } => Some(declaration.as_str()),
                _ => None,
            })
            .collect();
        for table in tables.values() {
            for (&owner, def) in &table.structs {
                let id = canonical_nominal_id(table.package, owner, &def.name);
                if referenced.contains(id.as_str()) {
                    nominal_types.insert(id, PublicNominalDef::Struct(def.clone()));
                }
            }
            for (&owner, def) in &table.enums {
                let id = canonical_nominal_id(table.package, owner, &def.name);
                if referenced.contains(id.as_str()) {
                    nominal_types.insert(id, PublicNominalDef::Enum(def.clone()));
                }
            }
        }
        let mut visited_ns = BTreeSet::new();

        for (export_path, &root_file) in facade_roots {
            let Some(scope) = scopes.get(&root_file) else {
                continue;
            };
            let mut map = BTreeMap::new();
            let use_local_fallback = spec.role == PackageRole::App
                && !spec.exports.contains_key(".")
                && spec.entry == Some(root_file)
                && export_path == ".";
            if use_local_fallback {
                for (name, binding) in &scope.local {
                    if let ResolvedBinding::Symbol(sym) = binding
                        && sym.kind == ItemKind::Component
                        && sym.owner.file == root_file
                    {
                        let pub_sym = self.project_binding(
                            binding,
                            tables,
                            components,
                            &mut namespaces,
                            &mut nominal_types,
                            &mut visited_ns,
                        );
                        map.insert(name.clone(), pub_sym);
                    }
                }
            }
            for (name, binding) in &scope.public_surface {
                let pub_sym = self.project_binding(
                    binding,
                    tables,
                    components,
                    &mut namespaces,
                    &mut nominal_types,
                    &mut visited_ns,
                );
                map.insert(name.clone(), pub_sym);
            }
            exports.insert(export_path.clone(), map);
        }

        let mut tokens = BTreeMap::new();
        let mut themes = BTreeMap::new();
        let mut diagnostics = Vec::new();
        for &file in spec.files.keys() {
            if let Some(scope) = scopes.get(&file) {
                diagnostics.extend(scope.diagnostics.iter().cloned());
            }
            if let Some(table) = tables.get(&file) {
                diagnostics.extend(table.diagnostics.iter().cloned());
                for (&owner, tok) in &table.tokens {
                    tokens.insert(owner, tok.clone());
                }
                for (&owner, theme) in &table.themes {
                    themes.insert(owner, theme.clone());
                }
            }
            if let Some(extra) = non_comp_diags.get(&file) {
                diagnostics.extend(extra.iter().cloned());
            }
        }

        let mut taint_map = BTreeMap::new();
        for (&owner, summary) in components {
            if spec.files.contains_key(&owner.file) {
                diagnostics.extend(summary.diagnostics.iter().cloned());
            }
            taint_map.insert(owner, summary.contract.taint_surface.clone());
        }
        sort_dedup_diagnostics(&mut diagnostics);

        let mut lib = CompiledLibrary {
            package_id: package,
            package_name: spec.name.clone(),
            role: spec.role,
            exports,
            namespaces,
            nominal_types,
            type_graph,
            components: components.clone(),
            tokens,
            themes,
            taint_map,
            diagnostics,
            digest_u64: 0,
            digest: [0; 32],
        };
        let digest = compute_library_digest(&lib);
        lib.digest_u64 = u64::from_le_bytes(digest[..8].try_into().unwrap_or([0; 8]));
        lib.digest = digest;
        lib
    }

    fn project_binding(
        &self,
        binding: &ResolvedBinding,
        tables: &BTreeMap<FileId, Arc<ModuleItemTable>>,
        components: &BTreeMap<OwnerId, Arc<ComponentSummary>>,
        namespaces: &mut BTreeMap<String, BTreeMap<String, PublicExportSymbol>>,
        nominal_types: &mut BTreeMap<String, PublicNominalDef>,
        visited_ns: &mut BTreeSet<FileId>,
    ) -> PublicExportSymbol {
        match binding {
            ResolvedBinding::Namespace(ns) => {
                let module_key = self.file_path(ns.file);
                if visited_ns.insert(ns.file) {
                    let mut members = BTreeMap::new();
                    for (name, child) in &ns.members {
                        let projected = self.project_binding(
                            child,
                            tables,
                            components,
                            namespaces,
                            nominal_types,
                            visited_ns,
                        );
                        members.insert(name.clone(), projected);
                    }
                    namespaces.insert(module_key.clone(), members);
                }
                PublicExportSymbol::Namespace {
                    file: ns.file,
                    module: module_key,
                }
            }
            ResolvedBinding::Symbol(sym) => {
                self.project_symbol(sym, tables, components, nominal_types)
            }
        }
    }

    fn project_symbol(
        &self,
        sym: &ResolvedSymbol,
        tables: &BTreeMap<FileId, Arc<ModuleItemTable>>,
        components: &BTreeMap<OwnerId, Arc<ComponentSummary>>,
        nominal_types: &mut BTreeMap<String, PublicNominalDef>,
    ) -> PublicExportSymbol {
        match sym.kind {
            ItemKind::Component => {
                if let Some(summary) = components.get(&sym.owner) {
                    let c = &summary.contract;
                    PublicExportSymbol::Component {
                        owner: sym.owner,
                        package: c.package,
                        type_parameters: c.type_parameters.len(),
                        parameters: c.parameters.clone(),
                        outputs: c
                            .outputs
                            .iter()
                            .map(|(k, v)| (k.clone(), v.ty_label.clone()))
                            .collect(),
                        events: c.events.clone(),
                        slots: c
                            .slots
                            .iter()
                            .map(|(k, v)| (k.clone(), v.to_slot_contract()))
                            .collect(),
                        parts: c.parts.clone(),
                        root_capability_mask: c.root_capability_mask,
                        single_flow_root: c.single_flow_root,
                        root_slot: c.root_slot.clone(),
                        forwarded_root_tag: c.forwarded_root.as_ref().map(|f| f.tag.clone()),
                        wraps_controller: c.wraps.as_ref().and_then(|w| w.controller_tag.clone()),
                    }
                } else {
                    PublicExportSymbol::Other {
                        owner: sym.owner,
                        kind: sym.kind,
                    }
                }
            }
            ItemKind::Struct => {
                let id = canonical_nominal_id(sym.package, sym.owner, &sym.name);
                if let Some(s) = tables
                    .get(&sym.owner.file)
                    .and_then(|t| t.structs.get(&sym.owner))
                {
                    nominal_types
                        .entry(id.clone())
                        .or_insert_with(|| PublicNominalDef::Struct(s.clone()));
                }
                PublicExportSymbol::Nominal {
                    id,
                    owner: sym.owner,
                    kind: ItemKind::Struct,
                }
            }
            ItemKind::Enum => {
                let id = canonical_nominal_id(sym.package, sym.owner, &sym.name);
                if let Some(e) = tables
                    .get(&sym.owner.file)
                    .and_then(|t| t.enums.get(&sym.owner))
                {
                    nominal_types
                        .entry(id.clone())
                        .or_insert_with(|| PublicNominalDef::Enum(e.clone()));
                }
                PublicExportSymbol::Nominal {
                    id,
                    owner: sym.owner,
                    kind: ItemKind::Enum,
                }
            }
            ItemKind::Tokens => {
                let id = canonical_nominal_id(sym.package, sym.owner, &sym.name);
                if let Some(tok) = tables
                    .get(&sym.owner.file)
                    .and_then(|t| t.tokens.get(&sym.owner))
                {
                    nominal_types
                        .entry(id.clone())
                        .or_insert_with(|| PublicNominalDef::Tokens(tok.clone()));
                }
                PublicExportSymbol::Nominal {
                    id,
                    owner: sym.owner,
                    kind: ItemKind::Tokens,
                }
            }
            ItemKind::TypeAlias => {
                if let Some(ta) = tables
                    .get(&sym.owner.file)
                    .and_then(|t| t.type_aliases.get(&sym.owner))
                {
                    PublicExportSymbol::TypeAlias {
                        owner: sym.owner,
                        type_parameters: ta.type_parameters.len(),
                        target: ta.target_label.clone(),
                    }
                } else {
                    PublicExportSymbol::Other {
                        owner: sym.owner,
                        kind: sym.kind,
                    }
                }
            }
            ItemKind::Fn => {
                if let Some(f) = tables
                    .get(&sym.owner.file)
                    .and_then(|t| t.functions.get(&sym.owner))
                {
                    PublicExportSymbol::Function {
                        owner: sym.owner,
                        type_parameters: f.type_parameters.len(),
                        parameters: f.parameters.clone(),
                        returns: f.return_type_label.clone(),
                    }
                } else {
                    PublicExportSymbol::Other {
                        owner: sym.owner,
                        kind: sym.kind,
                    }
                }
            }
            ItemKind::Const => {
                if let Some(c) = tables
                    .get(&sym.owner.file)
                    .and_then(|t| t.consts.get(&sym.owner))
                {
                    PublicExportSymbol::Constant {
                        owner: sym.owner,
                        ty: c.ty_label.clone(),
                        taint: c.taint,
                    }
                } else {
                    PublicExportSymbol::Other {
                        owner: sym.owner,
                        kind: sym.kind,
                    }
                }
            }
            ItemKind::Context => {
                if let Some((_, ty, taint, has_default)) = tables
                    .get(&sym.owner.file)
                    .and_then(|t| t.contexts.get(&sym.owner))
                {
                    PublicExportSymbol::Context {
                        owner: sym.owner,
                        ty: ty.clone(),
                        taint: *taint,
                        has_default: *has_default,
                    }
                } else {
                    PublicExportSymbol::Other {
                        owner: sym.owner,
                        kind: sym.kind,
                    }
                }
            }
            ItemKind::Theme => {
                if let Some(th) = tables
                    .get(&sym.owner.file)
                    .and_then(|t| t.themes.get(&sym.owner))
                {
                    PublicExportSymbol::Theme {
                        owner: sym.owner,
                        schema: th.schema_name.clone(),
                        is_high_contrast: th.is_high_contrast,
                    }
                } else {
                    PublicExportSymbol::Other {
                        owner: sym.owner,
                        kind: sym.kind,
                    }
                }
            }
            ItemKind::Skin => {
                if let Some(sk) = tables
                    .get(&sym.owner.file)
                    .and_then(|t| t.skins.get(&sym.owner))
                {
                    PublicExportSymbol::Skin {
                        owner: sym.owner,
                        parameters: sk.parameters.clone(),
                        root_caps: sk.root_caps,
                        part_caps: sk.part_caps.clone(),
                    }
                } else {
                    PublicExportSymbol::Other {
                        owner: sym.owner,
                        kind: sym.kind,
                    }
                }
            }
            other => PublicExportSymbol::Other {
                owner: sym.owner,
                kind: other,
            },
        }
    }
}

struct LibraryInputs<'a> {
    package: PackageId,
    spec: &'a PackageSpec,
    facade_roots: &'a BTreeMap<String, FileId>,
    scopes: &'a BTreeMap<FileId, Arc<ModuleScope>>,
    tables: &'a BTreeMap<FileId, Arc<ModuleItemTable>>,
    non_comp_diags: &'a BTreeMap<FileId, Arc<[CompilerDiagnostic]>>,
    components: &'a BTreeMap<OwnerId, Arc<ComponentSummary>>,
}

pub(super) fn compute_library_digest(lib: &CompiledLibrary) -> [u8; 32] {
    let mut h = Blake3Hasher::new();
    h.update(b"fret.compiled_library.v1\0");
    h.update(&lib.package_id.raw().to_le_bytes());
    h.update(lib.package_name.as_bytes());
    h.update(&[0, lib.role as u8]);

    for (path, bindings) in &lib.exports {
        h.update(b"E:");
        h.update(path.as_bytes());
        h.update(&[0]);
        for (name, sym) in bindings {
            hash_export_symbol(&mut h, name, sym);
        }
    }
    for (module, bindings) in &lib.namespaces {
        h.update(b"N:");
        h.update(module.as_bytes());
        h.update(&[0]);
        for (name, sym) in bindings {
            hash_export_symbol(&mut h, name, sym);
        }
    }
    for id in lib.type_graph.nodes.keys() {
        h.update(&(id.len() as u64).to_le_bytes());
        h.update(id.as_bytes());
    }
    for (id, def) in &lib.nominal_types {
        h.update(b"T:");
        h.update(id.as_bytes());
        h.update(&[0]);
        match def {
            PublicNominalDef::Struct(s) => {
                h.update(&[1]);
                h.update(s.name.as_bytes());
                for f in &s.fields {
                    h.update(&[0]);
                    h.update(f.name.as_bytes());
                    h.update(&[0]);
                    h.update(f.ty_label.as_bytes());
                    h.update(&[
                        f.taint as u8,
                        u8::from(f.has_default),
                        u8::from(f.non_percent),
                    ]);
                }
            }
            PublicNominalDef::Enum(e) => {
                h.update(&[2]);
                h.update(e.name.as_bytes());
                for (v, payload) in &e.variants {
                    h.update(&[0]);
                    h.update(v.as_bytes());
                    h.update(&[0]);
                    if let Some(p) = payload {
                        h.update(p.as_bytes());
                    }
                }
            }
            PublicNominalDef::Tokens(tok) => {
                h.update(&[3]);
                h.update(tok.name.as_bytes());
                for (path, slot) in &tok.slots {
                    h.update(&[0]);
                    h.update(path.as_bytes());
                    h.update(&[0]);
                    h.update(slot.ty_label.as_bytes());
                }
            }
        }
    }
    for (owner, summary) in &lib.components {
        h.update(b"C:");
        h.update(&owner.file.raw().to_le_bytes());
        h.update(&owner.local.canonical_name.to_le_bytes());
        h.update(&owner.local.disambiguator.to_le_bytes());
        h.update(&summary.digest.to_le_bytes());
    }
    for (owner, tok) in &lib.tokens {
        h.update(b"K:");
        h.update(&owner.file.raw().to_le_bytes());
        h.update(&owner.local.canonical_name.to_le_bytes());
        h.update(tok.name.as_bytes());
        for (path, slot) in &tok.slots {
            h.update(&[0]);
            h.update(path.as_bytes());
            h.update(&[0]);
            h.update(slot.ty_label.as_bytes());
            if let Some(val) = &slot.value {
                h.update(&val.digest().to_le_bytes());
            }
        }
    }
    for (owner, theme) in &lib.themes {
        h.update(b"H:");
        h.update(&owner.file.raw().to_le_bytes());
        h.update(&owner.local.canonical_name.to_le_bytes());
        h.update(theme.name.as_bytes());
        h.update(&[u8::from(theme.is_high_contrast)]);
        for (k, val) in &theme.values {
            h.update(&[0]);
            h.update(k.as_bytes());
            h.update(&val.digest().to_le_bytes());
        }
    }
    for (owner, taint) in &lib.taint_map {
        h.update(b"S:");
        h.update(&owner.file.raw().to_le_bytes());
        h.update(&owner.local.canonical_name.to_le_bytes());
        h.update(&[
            u8::from(taint.accepts_secret),
            u8::from(taint.secret_layout_requirements.0),
            u8::from(taint.secret_layout_requirements.1),
        ]);
        for (k, t) in &taint.params {
            h.update(k.as_bytes());
            h.update(&[*t as u8]);
        }
    }
    for diag in &lib.diagnostics {
        h.update(b"D:");
        h.update(&[diag.severity as u8]);
        h.update(diag.code.as_bytes());
        h.update(&[0]);
        h.update(diag.path.as_bytes());
        h.update(&[0]);
        if let Some((start, end)) = diag.span {
            h.update(&start.to_le_bytes());
            h.update(&end.to_le_bytes());
        }
        h.update(diag.message.as_bytes());
        h.update(&[0]);
    }
    h.finalize()
}

fn hash_parameters(h: &mut Blake3Hasher, params: &[FnParamSummary]) {
    h.update(&(params.len() as u64).to_le_bytes());
    for p in params {
        for field in [&p.name, &p.ty_label] {
            h.update(&(field.len() as u64).to_le_bytes());
            h.update(field.as_bytes());
        }
        h.update(&[p.direction as u8, u8::from(p.has_default), p.taint as u8]);
    }
}

fn hash_export_symbol(h: &mut Blake3Hasher, name: &str, sym: &PublicExportSymbol) {
    h.update(name.as_bytes());
    h.update(&[0]);
    match sym {
        PublicExportSymbol::Component {
            owner,
            package,
            type_parameters,
            single_flow_root,
            root_slot,
            root_capability_mask,
            forwarded_root_tag,
            wraps_controller,
            ..
        } => {
            h.update(&[1]);
            h.update(&package.raw().to_le_bytes());
            h.update(&owner.file.raw().to_le_bytes());
            h.update(&owner.local.canonical_name.to_le_bytes());
            h.update(&(*type_parameters as u64).to_le_bytes());
            h.update(&[
                u8::from(*single_flow_root),
                root_capability_mask.unwrap_or(0),
            ]);
            if let Some(r) = root_slot {
                h.update(r.as_bytes());
            }
            h.update(&[0]);
            if let Some(tag) = forwarded_root_tag {
                h.update(tag.as_bytes());
            }
            h.update(&[0]);
            if let Some(w) = wraps_controller {
                h.update(w.as_bytes());
            }
        }
        PublicExportSymbol::Namespace { file, module } => {
            h.update(&[2]);
            h.update(&file.raw().to_le_bytes());
            h.update(module.as_bytes());
        }
        PublicExportSymbol::Nominal { id, owner, kind } => {
            h.update(&[3, *kind as u8]);
            h.update(id.as_bytes());
            h.update(&owner.file.raw().to_le_bytes());
        }
        PublicExportSymbol::TypeAlias {
            owner,
            type_parameters,
            target,
        } => {
            h.update(&[4]);
            h.update(&owner.file.raw().to_le_bytes());
            h.update(&(*type_parameters as u64).to_le_bytes());
            h.update(target.as_bytes());
        }
        PublicExportSymbol::Function {
            owner,
            type_parameters,
            returns,
            parameters,
        } => {
            h.update(&[5]);
            h.update(&owner.local.canonical_name.to_le_bytes());
            hash_parameters(h, parameters);
            h.update(&owner.file.raw().to_le_bytes());
            h.update(&(*type_parameters as u64).to_le_bytes());
            h.update(returns.as_bytes());
        }
        PublicExportSymbol::Constant { owner, ty, taint } => {
            h.update(&[6, *taint as u8]);
            h.update(&owner.file.raw().to_le_bytes());
            h.update(ty.as_bytes());
        }
        PublicExportSymbol::Context {
            owner,
            ty,
            taint,
            has_default,
        } => {
            h.update(&[7, *taint as u8, u8::from(*has_default)]);
            h.update(&owner.file.raw().to_le_bytes());
            h.update(ty.as_bytes());
        }
        PublicExportSymbol::Theme {
            owner,
            schema,
            is_high_contrast,
        } => {
            h.update(&[8, u8::from(*is_high_contrast)]);
            h.update(&owner.file.raw().to_le_bytes());
            h.update(schema.as_bytes());
        }
        PublicExportSymbol::Skin {
            owner,
            root_caps,
            parameters,
            part_caps,
        } => {
            h.update(&[9, *root_caps]);
            h.update(&owner.local.canonical_name.to_le_bytes());
            hash_parameters(h, parameters);
            h.update(&(part_caps.len() as u64).to_le_bytes());
            for (part, caps) in part_caps {
                h.update(&(part.len() as u64).to_le_bytes());
                h.update(part.as_bytes());
                h.update(&[*caps]);
            }
            h.update(&owner.file.raw().to_le_bytes());
        }
        PublicExportSymbol::Other { owner, kind } => {
            h.update(&[10, *kind as u8]);
            h.update(&owner.file.raw().to_le_bytes());
        }
    }
    h.update(&[0xff]);
}

// ---------------------------------------------------------------------------
// HIR-Only Package Graph Loader (Zero CST usage)
// ---------------------------------------------------------------------------

struct Workspace {
    root: String,
    manifest: WorkspaceManifest,
}

// Indices are local to one discovery pass. Normalized paths identify
// packages across loads, including multiple versions of the same package.
struct PackageRecord {
    root: String,
    manifest: PackageManifest,
    target: Option<usize>,
}

struct PackageGraphLoader<'a> {
    fs: &'a dyn PackageFs,
    shared: Arc<BTreeMap<String, FrozenPackage>>,
    workspace: Option<Workspace>,
    root_lints: ManifestLints,
    root_diagnostics_end: usize,
    packages: Vec<PackageRecord>,
    package_ids: BTreeMap<String, Option<usize>>,
    dependencies: Vec<BTreeMap<String, usize>>,
    dependency_paths: Option<BTreeMap<String, BTreeMap<String, String>>>,
    diagnostics: Vec<CompilerDiagnostic>,
}

/// Resolve only manifests. Invalid edges still discover packages but never
/// enter the directory map exposed to source tooling.
pub(crate) fn resolve_packages(fs: &dyn PackageFs, package_root: &str) -> PackageResolution {
    let Ok(loader) = PackageGraphLoader::new(
        fs,
        package_root,
        None,
        true,
        &Default::default(),
        Arc::default(),
    ) else {
        return PackageResolution::default();
    };
    PackageResolution {
        dependencies: loader.dependency_paths.unwrap_or_default(),
        manifests: loader
            .packages
            .into_iter()
            .map(|p| (p.root, p.manifest))
            .collect(),
    }
}

impl<'a> PackageGraphLoader<'a> {
    fn new(
        fs: &'a dyn PackageFs,
        package_root: &str,
        supplied: Option<&WorkspaceManifest>,
        collect_paths: bool,
        options: &crate::CompileOptions,
        shared: Arc<BTreeMap<String, FrozenPackage>>,
    ) -> Result<Self, QueryError> {
        let root = normalized_path(fs, "", package_root).ok_or_else(|| {
            QueryError::PackageLoad(vec![CompilerDiagnostic::error(
                "E604",
                package_root,
                None,
                "invalid package root path",
            )])
        })?;
        let mut diagnostics = Vec::new();
        let mut root_lints = ManifestLints::default();
        let workspace = find_workspace(
            fs,
            &root,
            supplied,
            options,
            &mut root_lints,
            &mut diagnostics,
        );
        if diagnostics.iter().any(|d| d.severity == Severity::Error) {
            return Err(QueryError::PackageLoad(diagnostics));
        }
        if shared.contains_key(&root) {
            return Err(QueryError::PackageLoad(vec![CompilerDiagnostic::error(
                "E507",
                &root,
                None,
                "a frozen library cannot be the worker entry",
            )]));
        }
        let mut graph = Self {
            fs,
            shared,
            workspace,
            root_lints,
            root_diagnostics_end: 0,
            packages: Vec::new(),
            dependencies: Vec::new(),
            dependency_paths: collect_paths.then(BTreeMap::new),
            package_ids: BTreeMap::new(),
            diagnostics,
        };
        if graph.load_package(&root, options).is_none() {
            return Err(QueryError::PackageLoad(graph.diagnostics));
        }
        graph.root_diagnostics_end = graph.diagnostics.len();
        graph.load_dependencies();
        Ok(graph)
    }

    fn load_package(&mut self, root: &str, options: &crate::CompileOptions) -> Option<usize> {
        if let Some(id) = self.package_ids.get(root) {
            return *id;
        }
        let workspace = self.workspace.as_ref().map(|ws| &ws.manifest);
        let (manifest, diagnostics) = if let Some(frozen) = self.shared.get(root) {
            (Some((*frozen.manifest).clone()), frozen.diagnostics.clone())
        } else {
            let mut dependency_lints = ManifestLints::default();
            let lints = if self.packages.is_empty() {
                &mut self.root_lints
            } else {
                &mut dependency_lints
            };
            read_manifest(self.fs, root, workspace, options, lints)
        };
        self.diagnostics.extend(diagnostics);
        let id = manifest.map(|manifest| {
            let id = self.packages.len();
            self.packages.push(PackageRecord {
                root: root.to_owned(),
                manifest,
                target: None,
            });
            self.dependencies.push(BTreeMap::new());
            id
        });
        self.package_ids.insert(root.to_owned(), id);
        id
    }

    fn load_dependencies(&mut self) {
        let mut package = 0;
        while let Some(current) = self.packages.get(package) {
            let root = current.root.clone();
            // Frozen edges refer to the same IDs as the shared HIR, even if the
            // consumer has a different workspace or newer sibling packages.
            if let Some(frozen) = self.shared.get(&root) {
                for (name, path) in frozen.dependencies.clone() {
                    if let Some(dep) = self.load_package(&path, &Default::default()) {
                        self.dependencies[package].insert(name, dep);
                    }
                }
                package += 1;
                continue;
            }
            let declarations = current.manifest.dependencies.clone();
            let target = current.manifest.mod_target.clone();
            for (name, spec) in &declarations {
                if target.as_ref().is_some_and(|target| name == &target.target) {
                    continue;
                }
                if let Some(dependency) = self.load_dependency(&root, name, Some(spec), None) {
                    self.dependencies[package].insert(name.clone(), dependency);
                }
            }
            if let Some(target) = target
                && let Some(host) = self.load_dependency(
                    &root,
                    &target.target,
                    declarations.get(&target.target),
                    Some(target.target_version),
                )
            {
                self.packages[package].target = Some(host);
            }
            package += 1;
        }
    }

    fn load_dependency(
        &mut self,
        root: &str,
        name: &str,
        spec: Option<&DependencySpec>,
        target_range: Option<SemVerRange>,
    ) -> Option<usize> {
        if !is_package_id(name) {
            self.manifest_error(root, "E603", format!("invalid package ID `{name}`"));
            return None;
        }
        let workspace_spec = self
            .workspace
            .as_ref()
            .and_then(|ws| ws.manifest.dependencies.get(name));
        let inherits =
            spec.is_some_and(|spec| spec.workspace) || target_range.is_some() && spec.is_none();
        let effective = if inherits { workspace_spec } else { spec }.cloned();
        if spec.is_some_and(|spec| spec.workspace) && effective.is_none() {
            self.manifest_error(
                root,
                "E603",
                format!("dependency `{name}` is missing from `[workspace.dependencies]`"),
            );
            return None;
        }
        let required = effective.as_ref().and_then(|spec| spec.version.as_deref());
        let path = if let Some(path) = effective.as_ref().and_then(|spec| spec.path.as_deref()) {
            let base = self
                .workspace
                .as_ref()
                .filter(|_| inherits)
                .map_or(root, |ws| &ws.root);
            if let Some(path) = relative_path(self.fs, base, path) {
                path
            } else {
                self.manifest_error(
                    root,
                    "E604",
                    format!("invalid or escaping dependency path `{path}`"),
                );
                return None;
            }
        } else {
            let Some(path) = self.find_dependency(root, name, required, target_range) else {
                let code = if target_range.is_some() {
                    "E609"
                } else {
                    "E603"
                };
                self.manifest_error(
                    root,
                    code,
                    format!(
                        "cannot resolve a compatible package `{name}` in the supplied filesystem"
                    ),
                );
                return None;
            };
            path
        };
        let id = self.load_package(&path, &Default::default())?;
        let manifest = &self.packages[id].manifest;
        let matching_name = manifest.name == name;
        let matching_version = compatible_version(manifest.version, required, target_range);
        if !matching_name {
            self.manifest_error(
                root,
                "E603",
                format!(
                    "dependency `{name}` resolves to package `{}`",
                    manifest.name
                ),
            );
        } else if !matching_version {
            self.manifest_error(
                root,
                "E609",
                format!("resolved version of `{name}` does not satisfy its dependency requirement"),
            );
        }
        let (allowed, role_name) = if target_range.is_some() {
            (PackageRole::App, "app")
        } else {
            (PackageRole::Library, "library")
        };
        if self.packages[id].manifest.role != allowed {
            self.manifest_error(
                root,
                "E507",
                format!("package `{name}` must have role `{role_name}` on this dependency edge"),
            );
        } else if matching_name
            && matching_version
            && let Some(paths) = &mut self.dependency_paths
        {
            paths
                .entry(root.to_owned())
                .or_default()
                .insert(name.to_owned(), path);
        }
        Some(id)
    }

    fn find_dependency(
        &self,
        root: &str,
        name: &str,
        required: Option<&str>,
        target_range: Option<SemVerRange>,
    ) -> Option<String> {
        let mut candidates = BTreeSet::new();
        if let Some(ws) = &self.workspace {
            for member in &ws.manifest.members {
                if let Some(path) = normalized_path(self.fs, &ws.root, member) {
                    candidates.insert(path);
                }
            }
        }
        if let Some(path) = relative_path(self.fs, parent_path(root).unwrap_or(root), name) {
            candidates.insert(path);
        }
        let workspace = self.workspace.as_ref().map(|ws| &ws.manifest);
        let role = if target_range.is_some() {
            PackageRole::App
        } else {
            PackageRole::Library
        };
        candidates
            .into_iter()
            .filter_map(|path| {
                let loaded;
                let manifest = if let Some(id) = self.package_ids.get(&path) {
                    &self.packages[(*id)?].manifest
                } else if let Some(frozen) = self.shared.get(&path) {
                    &frozen.manifest
                } else {
                    (loaded, _) = read_manifest(
                        self.fs,
                        &path,
                        workspace,
                        &Default::default(),
                        &mut ManifestLints::default(),
                    );
                    loaded.as_ref()?
                };
                (manifest.name == name
                    && compatible_version(manifest.version, required, target_range))
                .then_some((
                    manifest.role == role,
                    manifest.version,
                    std::cmp::Reverse(path),
                ))
            })
            .max()
            .map(|(_, _, path)| path.0)
    }

    fn manifest_error(&mut self, root: &str, code: &str, message: impl Into<String>) {
        self.diagnostics.push(CompilerDiagnostic::error(
            code,
            join_path(root, MANIFEST_FILENAME),
            None,
            message,
        ));
    }

    fn check_package_cycles(&mut self) -> Vec<usize> {
        let edges: Vec<Vec<_>> = self
            .dependencies
            .iter()
            .zip(&self.packages)
            .map(|(dependencies, package)| {
                dependencies
                    .values()
                    .copied()
                    .chain(package.target)
                    .collect()
            })
            .collect();
        match dependency_order(&edges, false) {
            Ok(order) => order,
            Err((from, to)) => {
                let package = &self.packages[from];
                let target = &self.packages[to];
                self.diagnostics.push(CompilerDiagnostic::error(
                    "E602",
                    join_path(&package.root, MANIFEST_FILENAME),
                    None,
                    format!(
                        "cyclic dependency from package `{}` to `{}`",
                        package.manifest.name, target.manifest.name
                    ),
                ));
                Vec::new()
            }
        }
    }

    fn load(
        mut self,
        db: &mut QueryDb,
        editor: bool,
        projected_entry: bool,
    ) -> Result<LoadedProject, QueryError> {
        let before = db.revision;
        let mut order = Vec::new();
        if !editor {
            order = self.check_package_cycles();
            if self
                .diagnostics
                .iter()
                .any(|diag| diag.severity == Severity::Error)
            {
                return Err(QueryError::PackageLoad(self.diagnostics));
            }
        }

        let mut project = LoadedProject::default();
        let mut specs = Vec::with_capacity(self.packages.len());
        let mut indices = BTreeMap::new();
        let mut owners = BTreeMap::new();
        let mut pending = VecDeque::new();
        for package in &self.packages {
            let manifest = &package.manifest;
            let id = db.intern_package(&package.root);
            indices.insert(id, specs.len());
            project.packages_by_root.insert(package.root.clone(), id);
            project
                .packages_by_name
                .entry(manifest.name.clone())
                .or_insert(id);
            if self.shared.contains_key(&package.root) {
                let spec = db.package_spec(id).ok_or(QueryError::MissingPackage(id))?;
                project
                    .files_by_path
                    .extend(spec.files.iter().map(|(&id, path)| (path.clone(), id)));
                specs.push(spec.clone());
                continue;
            }
            specs.push(PackageSpec {
                root: package.root.clone(),
                name: manifest.name.clone(),
                role: manifest.role,
                resources: if editor {
                    BTreeMap::new()
                } else {
                    resource_inputs(self.fs, &package.root, manifest)
                },
                ..PackageSpec::default()
            });
        }
        project.root = project.packages_by_root[&self.packages[0].root];

        specs[0].projected_library_entry = projected_entry;
        let mut dirty = vec![false; self.packages.len()];
        for (index, package) in self.packages.iter().enumerate() {
            if self.shared.contains_key(&package.root) {
                continue;
            }
            let spec = &mut specs[index];
            let id_for = |index: usize| project.packages_by_root[&self.packages[index].root];
            spec.dependencies = self.dependencies[index]
                .iter()
                .map(|(name, &target)| (name.clone(), id_for(target)))
                .collect();
            spec.mod_target = package.target.map(id_for);
            if spec.mod_target.is_some()
                && let Some(target) = &package.manifest.mod_target
                && package.manifest.dependencies.contains_key(&target.target)
            {
                spec.used_dependencies.insert(target.target.clone());
            }
            for (export, relative) in package
                .manifest
                .entry
                .iter()
                .map(|entry| (None, entry))
                .chain(
                    package
                        .manifest
                        .exports
                        .iter()
                        .map(|(key, path)| (Some(key), path)),
                )
            {
                if let Some(key) = export
                    && key != "."
                    && normalized_export_key(key.strip_prefix("./").unwrap_or_default()).as_ref()
                        != Some(key)
                {
                    self.diagnostics.push(CompilerDiagnostic::error(
                        "E603",
                        join_path(&package.root, MANIFEST_FILENAME),
                        None,
                        format!("`[exports]` key `{key}` must be a normalized subpath"),
                    ));
                    continue;
                }
                match load_source(db, self.fs, &mut project, spec, relative) {
                    Ok(file) => {
                        match export {
                            Some(key) => {
                                spec.exports.insert(key.clone(), file);
                            }
                            None => spec.entry = Some(file),
                        }
                        if owners.insert(file, index).is_none() {
                            pending.push_back(file);
                        }
                    }
                    Err(diag) => self.diagnostics.push(diag),
                }
            }
        }

        while let Some(file) = pending.pop_front() {
            let index = owners[&file];
            let package = &self.packages[index];
            let path = db.file_path(file);
            let package_id = project.packages_by_root[&package.root];
            let mut bindings = BTreeMap::new();
            let snapshot = if editor {
                db.editor_module_snapshot(file)
            } else {
                db.module_snapshot(file)
            };
            let snapshot = match snapshot {
                Ok(snapshot) => snapshot,
                Err(_) if editor => continue,
                Err(QueryError::Frontend(..)) if package.manifest.role == PackageRole::Mod => {
                    return Err(QueryError::PackageLoad(db.syntax_diagnostics(
                        file,
                        &path,
                        package.manifest.role,
                    )?));
                }
                Err(err) => return Err(err),
            };
            for (item, import) in snapshot.items().imports() {
                let span = snapshot
                    .source_map()
                    .item(item)
                    .map(|range| (range.start, range.end));
                let error = |code, message| CompilerDiagnostic::error(code, &path, span, message);
                let target = if import.starts_with('/') || !valid_path(import) {
                    Err(error("E604", format!("invalid import path `{import}`")))
                } else if import.starts_with("./") || import.starts_with("../") {
                    match resolve_relative_import(self.fs, &package.root, &path, import) {
                        Some(relative) => {
                            load_source(db, self.fs, &mut project, &mut specs[index], &relative)
                                .map_err(|d| {
                                    if d.code == "E603" {
                                        error(
                                            "E603",
                                            format!(
                                                "cannot load relative import `{import}`: {}",
                                                d.message
                                            ),
                                        )
                                    } else {
                                        d
                                    }
                                })
                                .inspect(|&target| {
                                    if owners.insert(target, index).is_none() {
                                        pending.push_back(target);
                                    }
                                })
                        }
                        None => Err(error(
                            "E604",
                            format!(
                                "relative import `{import}` escapes the package `src` directory or crosses an escaping symlink"
                            ),
                        )),
                    }
                } else {
                    if let Some((name, _)) = split_import_path(import)
                        && specs[index].dependencies.contains_key(name)
                    {
                        specs[index].used_dependencies.insert(name.to_owned());
                    }
                    resolve_package_import(&specs[index], import, |id| {
                        indices.get(&id).map(|&index| &specs[index])
                    })
                    .map_err(|message| error("E603", message))
                };
                match target {
                    Ok(target) => {
                        bindings.insert(import.to_owned(), target);
                    }
                    Err(diag) => self.diagnostics.push(diag),
                }
            }
            let prior = db.revision;
            db.set_manifest(file, Manifest::new(package_id, bindings));
            dirty[index] |= prior != db.revision
                || db.sources[&file].1 > before
                || db.file_paths[&file].1 > before;
        }

        for (package, mut spec) in self.packages.iter().zip(specs) {
            let id = project.packages_by_root[&package.root];
            if self.shared.contains_key(&package.root) {
                continue;
            }
            spec.manifest = Some(Arc::new(package.manifest.clone()));
            db.set_package(id, spec);
        }
        if !editor {
            if self
                .diagnostics
                .iter()
                .any(|diag| diag.severity == Severity::Error)
            {
                return Err(QueryError::PackageLoad(self.diagnostics));
            }
            // Only advance queries verified immediately before this load, and only
            // for libraries whose complete input closure was re-read unchanged.
            // Later catalog changes advance the revision again before semantic use.
            if before != db.revision && !db.memos.is_empty() {
                let mut clean = BTreeSet::new();
                for index in order {
                    let package = &self.packages[index];
                    let id = project.packages_by_root[&package.root];
                    dirty[index] = dirty[index]
                        || db.packages[&id].1 > before
                        || self.dependencies[index]
                            .values()
                            .copied()
                            .chain(package.target)
                            .any(|dep| dirty[dep]);
                    if !dirty[index] && package.manifest.role == PackageRole::Library {
                        clean.insert(id);
                    }
                }
                db.verify_unchanged_libraries(before, &clean);
            }
            self.check_surfaces(db, &project)?;
        }
        project.root_lints = self.root_lints;
        project.root_diagnostics_end = self.root_diagnostics_end;
        project.load_diagnostics = self.diagnostics;
        Ok(project)
    }

    fn check_surfaces(
        &mut self,
        db: &mut QueryDb,
        project: &LoadedProject,
    ) -> Result<(), QueryError> {
        let mut scopes = BTreeMap::new();
        for package in &self.packages {
            let id = project.packages_by_root[&package.root];
            let spec = db.package_spec(id).ok_or(QueryError::MissingPackage(id))?;
            let files = spec.files.clone();
            let mut symbols = BTreeMap::new();
            for (file, path) in files {
                let scope = db.module_scope(file)?;
                if self.shared.contains_key(&package.root) {
                    scopes.insert(file, scope);
                    continue;
                }
                let relative = path
                    .strip_prefix(&package.root)
                    .unwrap_or(&path)
                    .trim_start_matches('/');
                for name in scope.package_surface.keys() {
                    let qualified = format!("{relative}::{name}");
                    let digest = crate::blake3_64(qualified.as_bytes());
                    if let Some(previous) = symbols.insert(digest, qualified.clone())
                        && previous != qualified
                    {
                        self.diagnostics.push(CompilerDiagnostic::error("E616", &path, None,
                            format!("exported symbols `{previous}` and `{qualified}` have the same BLAKE3_64 hash")));
                    }
                }
                scopes.insert(file, scope);
            }
        }

        for start in std::iter::once(0).chain(self.packages[0].target) {
            let mut pending = vec![start];
            let mut visited = BTreeSet::new();
            let mut exports = BTreeMap::new();
            let mut conflicts = BTreeSet::new();
            while let Some(index) = pending.pop() {
                if !visited.insert(index) {
                    continue;
                }
                let package = &self.packages[index];
                let [major, ..] = package.manifest.version;
                let id = project.packages_by_root[&package.root];
                let spec = db.package_spec(id).ok_or(QueryError::MissingPackage(id))?;
                for (subpath, file) in &spec.exports {
                    for name in scopes[file].public_surface.keys() {
                        let key = (&package.manifest.name, subpath, name);
                        let (previous, other) =
                            *exports.entry(key).or_insert((major, &package.root));
                        if previous != major && conflicts.insert(key) {
                            self.diagnostics.push(CompilerDiagnostic::error(
                                "E615", join_path(&self.packages[start].root, MANIFEST_FILENAME), None,
                                format!("package `{}` has incompatible major versions {previous} and {major} exporting `{subpath}::{name}` from `{other}` and `{}`", package.manifest.name, package.root),
                            ));
                        }
                    }
                }
                pending.extend(self.dependencies[index].values().rev().copied());
            }
        }
        if self
            .diagnostics
            .iter()
            .any(|diag| diag.severity == Severity::Error)
        {
            return Err(QueryError::PackageLoad(std::mem::take(
                &mut self.diagnostics,
            )));
        }
        Ok(())
    }
}

fn load_source(
    db: &mut QueryDb,
    fs: &dyn PackageFs,
    project: &mut LoadedProject,
    spec: &mut PackageSpec,
    relative: &str,
) -> Result<FileId, CompilerDiagnostic> {
    let path = join_path(&spec.root, relative);
    if let Some(&file) = project.files_by_path.get(&path) {
        if spec.files.contains_key(&file) {
            return Ok(file);
        }
        return Err(CompilerDiagnostic::error(
            "E603",
            path,
            None,
            "source module belongs to multiple packages",
        ));
    }
    if relative_path(fs, &spec.root, relative).is_none() {
        return Err(CompilerDiagnostic::error(
            "E604",
            path,
            None,
            "module path crosses an escaping symlink",
        ));
    }
    let source = if let Some(shared) = fs.shared_source(&path) {
        shared
    } else if let Some(bytes) = fs.source_bytes(&path) {
        let text = std::str::from_utf8(&bytes).map_err(|error| {
            let offset = u32::try_from(error.valid_up_to()).unwrap_or(u32::MAX);
            CompilerDiagnostic::error(
                "E101",
                &path,
                Some((offset, offset.saturating_add(1))),
                "source contains invalid UTF-8",
            )
        })?;
        Arc::from(text)
    } else {
        return Err(CompilerDiagnostic::error(
            "E603",
            path,
            None,
            "source module is missing",
        ));
    };
    let file = db.intern_file(&path);
    project.files_by_path.insert(path.clone(), file);
    spec.files.insert(file, path.clone());
    db.set_file_path(file, path);
    db.set_source(file, source);
    Ok(file)
}

pub(super) fn resolve_relative_import(
    fs: &dyn PackageFs,
    root: &str,
    from: &str,
    import: &str,
) -> Option<String> {
    let source_root = join_path(root, "src");
    let relative = from.strip_prefix(&source_root)?.strip_prefix('/')?;
    let directory = parent_path(relative)?;
    let normalized = normalize_contained_path(fs, &source_root, directory, import).ok()?;
    relative_path(fs, &join_path(&source_root, directory), import)?;
    Some(join_path("src", &normalized))
}

pub(super) fn resolve_package_import<'a>(
    spec: &PackageSpec,
    import: &str,
    package: impl Fn(PackageId) -> Option<&'a PackageSpec>,
) -> Result<FileId, String> {
    let (name, subpath) =
        split_import_path(import).ok_or_else(|| format!("invalid package import `{import}`"))?;
    let target = spec
        .mod_target
        .and_then(&package)
        .filter(|target| target.name == name);
    let dependency = spec
        .dependencies
        .get(name)
        .copied()
        .and_then(package)
        .or(target)
        .ok_or_else(|| {
            format!("package `{name}` is neither a declared dependency nor the Mod target")
        })?;
    dependency
        .exports
        .get(&subpath)
        .copied()
        .ok_or_else(|| format!("`{import}` is missing from the package's `[exports]`"))
}

impl QueryDb {
    fn intern_package(&mut self, root: &str) -> PackageId {
        if let Some(&id) = self.package_ids.get(root) {
            id
        } else {
            while self.packages.contains_key(&PackageId::new(self.next_pkg))
                || self
                    .manifests
                    .values()
                    .any(|m| m.package().raw() == self.next_pkg)
            {
                self.next_pkg += 1;
            }
            let id = PackageId::new(self.next_pkg);
            self.next_pkg += 1;
            self.package_ids.insert(root.to_owned(), id);
            id
        }
    }
    fn intern_file(&mut self, full_path: &str) -> FileId {
        if let Some(&id) = self.file_ids.get(full_path) {
            id
        } else {
            while self.sources.contains_key(&FileId::new(self.next_file))
                || self.manifests.contains_key(&FileId::new(self.next_file))
                || self.file_paths.contains_key(&FileId::new(self.next_file))
            {
                self.next_file += 1;
            }
            let id = FileId::new(self.next_file);
            self.next_file += 1;
            self.file_ids.insert(full_path.to_owned(), id);
            id
        }
    }
}
fn dependency_order(
    edges: &[Vec<usize>],
    recover_cycles: bool,
) -> Result<Vec<usize>, (usize, usize)> {
    #[derive(Clone, Copy)]
    enum Visit {
        New,
        Active,
        Done,
    }
    let mut visits = vec![Visit::New; edges.len()];
    let mut order = Vec::with_capacity(edges.len());
    let mut stack = Vec::new();
    for (node, children) in edges.iter().enumerate() {
        if !matches!(visits[node], Visit::New) {
            continue;
        }
        visits[node] = Visit::Active;
        stack.push((node, children.iter()));
        while let Some((node, children)) = stack.last_mut() {
            if let Some(&child) = children.next() {
                match visits[child] {
                    Visit::New => {
                        visits[child] = Visit::Active;
                        stack.push((child, edges[child].iter()));
                    }
                    Visit::Active if !recover_cycles => return Err((*node, child)),
                    Visit::Active | Visit::Done => {}
                }
            } else {
                visits[*node] = Visit::Done;
                order.push(*node);
                stack.pop();
            }
        }
    }
    Ok(order)
}

fn find_workspace(
    fs: &dyn PackageFs,
    root: &str,
    supplied: Option<&WorkspaceManifest>,
    options: &crate::CompileOptions,
    lints: &mut ManifestLints,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) -> Option<Workspace> {
    let ancestors = || std::iter::successors(Some(root), |path| parent_path(path));
    for ancestor in ancestors() {
        let manifest_path = join_path(ancestor, MANIFEST_FILENAME);
        if !fs.is_symlink_escape(&manifest_path)
            && let Some(source) = fs.source_text(&manifest_path)
        {
            let mut errors = Vec::new();
            let workspace = lints.discover_workspace(&source, &manifest_path, options, &mut errors);
            if workspace.is_some() || !errors.is_empty() {
                // The selected manifest reports its own diagnostics during the full parse.
                if ancestor != root {
                    diagnostics.extend(errors);
                }
                return workspace.map(|manifest| Workspace {
                    root: ancestor.to_owned(),
                    manifest: supplied.cloned().unwrap_or(manifest),
                });
            }
        }
    }
    let supplied = supplied?;
    let base = ancestors()
        .find(|ancestor| {
            supplied
                .members
                .iter()
                .any(|member| relative_path(fs, ancestor, member).as_deref() == Some(root))
        })
        .unwrap_or_else(|| parent_path(root).unwrap_or(root));
    Some(Workspace {
        root: base.to_owned(),
        manifest: supplied.clone(),
    })
}

fn read_manifest(
    fs: &dyn PackageFs,
    root: &str,
    workspace: Option<&WorkspaceManifest>,
    options: &crate::CompileOptions,
    lints: &mut ManifestLints,
) -> (Option<PackageManifest>, Vec<CompilerDiagnostic>) {
    let path = join_path(root, MANIFEST_FILENAME);
    if let Some(entries) = fs.list_dir(root) {
        for required in [MANIFEST_FILENAME, LOCKFILE_FILENAME] {
            if let Some(entry) = entries
                .iter()
                .filter(|entry| *entry != required && entry.eq_ignore_ascii_case(required))
                .min()
            {
                return (
                    None,
                    vec![CompilerDiagnostic::error(
                        "E601",
                        join_path(root, entry),
                        None,
                        format!("filename must be exact lowercase `{required}`"),
                    )],
                );
            }
        }
    }
    if fs.is_symlink_escape(&path) {
        return (
            None,
            vec![CompilerDiagnostic::error(
                "E604",
                path,
                None,
                "manifest crosses an escaping symlink",
            )],
        );
    }
    let Some(source) = fs.source_text(&path) else {
        return (
            None,
            vec![CompilerDiagnostic::error(
                "E601",
                path,
                None,
                "could not read exact lowercase `fret.toml`",
            )],
        );
    };
    let (manifest, _, mut diagnostics) =
        parse_manifest_tracked(fs, root, &source, workspace, options, lints);
    if let Some(manifest) = &manifest
        && !is_package_id(&manifest.name)
    {
        diagnostics.push(CompilerDiagnostic::error(
            "E608",
            &path,
            None,
            format!("invalid `[package] name` `{}`", manifest.name),
        ));
    }
    if manifest.is_none() && diagnostics.is_empty() {
        diagnostics.push(CompilerDiagnostic::error(
            "E608",
            &path,
            None,
            "manifest is missing `[package]`",
        ));
    }
    (manifest, diagnostics)
}

fn compatible_version(
    version: SemVer,
    required: Option<&str>,
    target_range: Option<SemVerRange>,
) -> bool {
    required.is_none_or(|requirement| matches_version(version, requirement))
        && target_range.is_none_or(|range| (range.min..range.max_excl).contains(&version))
}

fn matches_version(version: SemVer, requirement: &str) -> bool {
    requirement.split(',').all(|clause| {
        let clause = clause.trim();
        if clause == "*" {
            return true;
        }
        let op_end = clause
            .find(|ch: char| !matches!(ch, '<' | '>' | '=' | '^' | '~'))
            .unwrap_or(clause.len());
        let Some((op, spelling)) = clause.split_at_checked(op_end) else {
            return false;
        };
        let spelling = spelling.trim();
        let components = spelling.split('.').count();
        if let Some(prefix) = spelling
            .strip_suffix(".*")
            .or_else(|| spelling.strip_suffix(".x"))
        {
            return matches!(op, "" | "=") && version_prefix(version, prefix);
        }
        let base = if components == 1 {
            spelling.parse::<u16>().ok().map(|major| [major, 0, 0])
        } else {
            parse_semver(spelling)
        };
        let Some(base) = base else { return false };
        match op {
            ">=" => version >= base,
            "<=" => version <= base,
            ">" => version > base,
            "<" => version < base,
            "=" => version.get(..components) == base.get(..components),
            "~" => {
                version >= base
                    && version[0] == base[0]
                    && (components == 1 || version[1] == base[1])
            }
            "" | "^" => {
                version >= base
                    && version[0] == base[0]
                    && (base[0] != 0
                        || components == 1
                        || version[1] == base[1]
                            && (base[1] != 0 || components == 2 || version[2] == base[2]))
            }
            _ => false,
        }
    })
}

fn version_prefix(version: SemVer, prefix: &str) -> bool {
    if let Some((major, minor)) = prefix.split_once('.') {
        matches!((major.parse::<u16>(), minor.parse::<u16>()), (Ok(major), Ok(minor)) if [major, minor] == [version[0], version[1]])
    } else {
        prefix.parse() == Ok(version[0])
    }
}

pub(super) fn parent_path(path: &str) -> Option<&str> {
    if path.is_empty() || path == "/" {
        None
    } else if let Some((parent, _)) = path.rsplit_once('/') {
        Some(if parent.is_empty() { "/" } else { parent })
    } else {
        Some("")
    }
}

pub(super) fn join_path(root: &str, tail: &str) -> String {
    if root.is_empty() || root == "/" || tail.is_empty() {
        format!("{root}{tail}")
    } else {
        format!("{root}/{tail}")
    }
}

pub(super) fn relative_path(fs: &dyn PackageFs, base: &str, path: &str) -> Option<String> {
    if path.starts_with('/') || path.is_empty() {
        return None;
    }
    normalized_path(fs, base, path)
}

fn normalized_path(fs: &dyn PackageFs, base: &str, path: &str) -> Option<String> {
    normalize_path(base, path, |part| fs.is_symlink_escape(part))
}

fn normalize_path(base: &str, path: &str, escapes: impl Fn(&str) -> bool) -> Option<String> {
    if !valid_path(path) {
        return None;
    }
    let mut normalized = if path.starts_with('/') {
        "/".to_owned()
    } else {
        base.to_owned()
    };
    let mut parts = normalized.split('/').filter(|part| !part.is_empty());
    let rooted = normalized.starts_with('/');
    let mut prefix = if rooted {
        "/".to_owned()
    } else {
        String::new()
    };
    if escapes(&prefix) {
        return None;
    }
    for part in &mut parts {
        prefix = join_path(&prefix, part);
        if escapes(&prefix) {
            return None;
        }
    }
    for part in path.split('/') {
        match part {
            "" | "." => continue,
            ".." => normalized.truncate(parent_path(&normalized)?.len()),
            part => normalized = join_path(&normalized, part),
        }
        if escapes(&normalized) {
            return None;
        }
    }
    Some(normalized)
}

fn is_package_id(name: &str) -> bool {
    fn segment(name: &str) -> bool {
        !name.is_empty()
            && name
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
    }
    if let Some(scoped) = name.strip_prefix('@') {
        scoped
            .split_once('/')
            .is_some_and(|(scope, package)| segment(scope) && segment(package))
    } else {
        segment(name)
    }
}

pub(super) fn split_import_path(path: &str) -> Option<(&str, String)> {
    let name = if path.starts_with('@') {
        let (_, after_scope) = path.split_once('/')?;
        let end = after_scope
            .find('/')
            .map_or(path.len(), |at| path.len() - after_scope.len() + at);
        path.get(..end)?
    } else {
        path.split('/').next()?
    };
    if !is_package_id(name) {
        return None;
    }
    let tail = path.strip_prefix(name)?;
    let subpath = if tail.is_empty() {
        ".".to_owned()
    } else {
        normalized_export_key(tail.strip_prefix('/')?)?
    };
    Some((name, subpath))
}

fn normalized_export_key(path: &str) -> Option<String> {
    if path.starts_with('/') || !valid_path(path) {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| format!("./{}", parts.join("/")))
}

fn resource_inputs(
    fs: &dyn PackageFs,
    root: &str,
    m: &PackageManifest,
) -> BTreeMap<String, Arc<[u8]>> {
    let mut paths = BTreeSet::new();
    if !m.asset_includes.is_empty() {
        paths = crate::model::resources::AssetFiles::collect(fs, root, &m.asset_includes).included;
    }
    paths.extend(
        m.font_families
            .values()
            .flat_map(|f| f.files.iter().cloned()),
    );
    paths.extend(m.cursors.values().map(|c| c.file.clone()));
    if let Some(spec) = &m.i18n {
        paths.insert(spec.canonical.clone());
        let dir = parent_path(&spec.canonical).unwrap_or_default();
        paths.extend(
            spec.locales
                .iter()
                .map(|l| join_path(dir, &format!("{l}.ftl"))),
        );
    }
    paths
        .into_iter()
        .filter_map(|path| {
            let normalized = normalize_contained_path(fs, root, "", &path).ok()?;
            let bytes = fs.read_bytes(&join_path(root, &normalized))?;
            Some((path, Arc::from(bytes)))
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::MemoryPackageFs;

    fn library(fs: &mut MemoryPackageFs, root: &str, name: &str, version: &str, tables: &str) {
        fs.insert_text(format!("{root}/fret.toml"), format!("[package]\nname='{name}'\nversion='{version}'\nrole='library'\n[exports]\n'.'='src/main.fret'\n{tables}"));
        fs.insert_text(
            format!("{root}/src/main.fret"),
            "@fret(1)\nexport component Widget() { row }",
        );
    }

    #[test]
    fn shared_host_tags_check_transitive_libraries_once() {
        let mut fs = MemoryPackageFs::new();
        library(&mut fs, "base", "base", "1.0.0", "");
        fs.insert_text(
            "base/src/main.fret",
            "@fret(1)\nexport component Widget() { vendor_frame }",
        );
        library(
            &mut fs,
            "ui",
            "ui",
            "1.0.0",
            "[dependencies]\nbase={path='../base'}",
        );
        fs.insert_text(
            "ui/src/main.fret",
            "@fret(1)\nexport import { Widget } from \"base\"",
        );
        let tags = ["vendor_frame"];
        let shared =
            SharedCompiledLibraries::compile_with_host_tags(&fs, &["ui"], None, &tags).unwrap();
        let mut worker = shared.worker();
        assert_eq!(worker.host_tags(), tags);
        for root in ["ui", "base"] {
            let library = shared.get(root).unwrap();
            assert!(!library.has_errors(), "{:?}", library.diagnostics);
            let id = library.package_id;
            assert!(Arc::ptr_eq(&worker.compiled_library(id).unwrap(), library));
            let ctx = worker.catalog_ctx_for_root(id);
            assert!(worker.package_errors_inner(id, ctx).unwrap().is_empty());
            let file = worker.package_spec(id).unwrap().exports["."];
            worker.module_semantics(file).unwrap();
            worker.interface_hash(file).unwrap();
        }
        for kind in [
            Q::CompiledLibrary,
            Q::PackageErrors,
            Q::ModuleSemantics,
            Q::InterfaceHash,
        ] {
            assert_eq!(worker.stats(kind).recomputes, 0, "{kind:?}");
            assert!(worker.stats(kind).hits >= 2, "{kind:?}");
        }
    }

    #[test]
    fn graph_order_is_independent_of_prior_dependency_and_file_ids() {
        let mut fs = MemoryPackageFs::new();
        for (name, component) in [("a", "Alpha"), ("b", "Beta")] {
            library(
                &mut fs,
                name,
                name,
                "1.0.0",
                "[assets]\ninclude=['assets/*.png']",
            );
            fs.insert_text(
                format!("{name}/src/main.fret"),
                format!(
                    r#"@fret(1)
export component {component}() {{ image(src: "assets/{name}.png") }}"#
                ),
            );
            let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
            png.extend_from_slice(&(component.len() as u32).to_be_bytes());
            png.extend_from_slice(&8u32.to_be_bytes());
            fs.insert_bytes(format!("{name}/assets/{name}.png"), png);
        }
        let mut db = QueryDb::new(4096);
        let manifest = "[package]\nname='app'\nrole='app'\nversion='1.0.0'\nentry='src/main.fret'\n[dependencies]\nb={path='../b'}\n";
        fs.insert_text("app/fret.toml", manifest);
        fs.insert_text(
            "app/src/main.fret",
            r#"@fret(1)
import { Beta } from "b"
export component App() { Beta() }"#,
        );
        let initial = compile(&mut db, &fs, "app");
        assert!(initial.fretb.is_some(), "{:?}", initial.diagnostics);
        fs.insert_text("app/fret.toml", format!("{manifest}a={{path='../a'}}"));
        fs.insert_text(
            "app/src/main.fret",
            r#"@fret(1)
import { Alpha } from "a"
import { Beta } from "b"
export component App() { col { Alpha()
 Beta() } }"#,
        );
        let warm = compile(&mut db, &fs, "app");
        let cold = compile(&mut QueryDb::default(), &fs, "app");
        assert!(warm.fretb.is_some(), "{:?}", warm.diagnostics);
        assert_eq!(warm.asset_paths.len(), 2);
        assert_eq!(warm.diagnostics, cold.diagnostics);
        assert!(warm.fretb == cold.fretb);
        for (name, component) in [("a", "Alpha"), ("b", "Beta")] {
            fs.insert_text(format!("{name}/src/main.fret"), format!("@fret(1)\nexport component {component}() {{ missing_{name} }}\ncomponent Broken() {{ let flag: Bool = 1; row }}"));
        }
        let warm = compile(&mut db, &fs, "app");
        let cold = compile(&mut QueryDb::default(), &fs, "app");
        assert!(warm.fretb.is_none());
        for name in ["a", "b"] {
            for code in ["E202", "E205"] {
                assert!(
                    warm.diagnostics
                        .iter()
                        .any(|d| d.code == code && d.path == format!("{name}/src/main.fret")),
                    "{:?}",
                    warm.diagnostics
                );
            }
        }
        assert_eq!(warm.diagnostics, cold.diagnostics);
    }

    fn compile(db: &mut QueryDb, fs: &MemoryPackageFs, root: &str) -> crate::CompileOutput {
        db.compile_package_output(
            fs,
            root,
            None,
            &crate::CompileOptions::default(),
            None,
            &[],
            false,
        )
    }

    #[test]
    fn mutual_recursion_survives_reverse_summary_queries_and_partial_eviction() {
        let mut fs = MemoryPackageFs::new();
        library(&mut fs, "cycle", "cycle", "1.0.0", "");
        fs.insert_text(
            "cycle/src/main.fret",
            "@fret(1)\nexport component A() { B() }\ncomponent B() { A() }",
        );
        let mut db = QueryDb::default();
        let project = db.load_package_graph(&fs, "cycle", None).unwrap();
        let file = project.files_by_path["cycle/src/main.fret"];
        let tree = db.item_tree(file).unwrap();
        let [a, b] = ["A", "B"].map(|name| {
            tree.items()
                .iter()
                .find_map(|(id, h)| {
                    (tree.name(id) == Some(name)).then_some(OwnerId::new(file, h.key))
                })
                .unwrap()
        });
        let cold = compile(&mut QueryDb::default(), &fs, "cycle");
        assert!(cold.diagnostics.iter().any(|d| d.code == "E216"));
        for evict in [false, true] {
            db.component_summary(b).unwrap();
            if evict {
                db.component_contract(b).unwrap();
                db.evict_lru(2);
                assert_eq!(db.memo_count(), 2);
            }
            let summary = db.component_summary(a).unwrap();
            assert!(
                summary.diagnostics.iter().any(|d| d.code == "E216"),
                "{:?}",
                summary.diagnostics
            );
            let warm = db.compile_loaded_project_output(
                &project,
                &crate::CompileOptions::default(),
                false,
            );
            assert_eq!(warm.diagnostics, cold.diagnostics);
        }
    }

    #[test]
    fn refreshing_shared_catalog_preserves_other_loaded_roots() {
        let mut fs = MemoryPackageFs::new();
        let descriptor = r#"{"schema":1,"package":"studio","key":"knob","properties":[],"parts":[],"events":[],"outputs":[],"variants":[],"types":[]}"#;
        library(
            &mut fs,
            "shared",
            "shared",
            "1.0.0",
            "[controls]\ncatalog='controls.json'",
        );
        fs.insert_text("shared/controls.json", "[]");
        fs.insert_text(
            "shared/src/main.fret",
            "@fret(1)\nexport component Widget() { studio::meter }",
        );
        for name in ["first", "second"] {
            fs.insert_text(format!("{name}/fret.toml"), format!("[package]\nname='{name}'\nrole='app'\nversion='1.0.0'\nentry='src/main.fret'\n[controls]\ncatalog='controls.json'\n[dependencies]\nshared={{path='../shared'}}"));
            fs.insert_text(
                format!("{name}/src/main.fret"),
                r#"@fret(1)
import { Widget } from "shared"
export component App() { col { studio::knob
 Widget() } }"#,
            );
        }
        fs.insert_text("first/controls.json", descriptor);
        fs.insert_text("second/controls.json", "[]");
        let mut db = QueryDb::new(4096);
        let first = db.load_package_graph(&fs, "first", None).unwrap();
        let opts = crate::CompileOptions::default();
        let before = db.compile_loaded_project_output(&first, &opts, false);
        assert!(
            before
                .diagnostics
                .iter()
                .any(|d| d.code == "E202" && d.path.starts_with("shared/"))
        );
        fs.insert_text("shared/controls.json", descriptor.replace("knob", "meter"));
        db.load_package_graph(&fs, "second", None).unwrap();
        let warm = db.compile_loaded_project_output(&first, &opts, false);
        let cold = compile(&mut QueryDb::default(), &fs, "first");
        assert!(cold.fretb.is_some(), "{:?}", cold.diagnostics);
        assert_eq!(warm.diagnostics, cold.diagnostics);
        assert_eq!(warm.fretb, cold.fretb);
    }

    #[test]
    fn synthetic_row_names_use_the_current_module_paths() {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "app/fret.toml",
            "[package]\nname='app'\nrole='app'\nversion='1.0.0'\nentry='src/main.fret'",
        );
        for (file, component) in [("a", "First"), ("b", "Second")] {
            fs.insert_text(
                format!("app/src/{file}.fret"),
                format!(
                    r#"@fret(1)
component InternalRow() {{ frame }}
component Preview(row_template: String) {{ frame }}
export component {component}() {{ Preview(row_template: "InternalRow") }}"#
                ),
            );
        }
        let mut db = QueryDb::new(4096);
        fs.insert_text(
            "app/src/main.fret",
            r#"@fret(1)
import { Second } from "./b.fret"
export component App() { Second() }"#,
        );
        let initial = compile(&mut db, &fs, "app");
        assert_eq!(initial.internal_row_entries, ["app::InternalRow"]);
        fs.insert_text(
            "app/src/main.fret",
            r#"@fret(1)
import { First } from "./a.fret"
import { Second } from "./b.fret"
export component App() { col { First()
 Second() } }"#,
        );
        let warm = compile(&mut db, &fs, "app");
        let cold = compile(&mut QueryDb::default(), &fs, "app");
        assert!(warm.fretb.is_some(), "{:?}", warm.diagnostics);
        assert_eq!(
            warm.internal_row_entries,
            ["app::InternalRow", "app::InternalRow@1"]
        );
        assert_eq!(warm.row_templates, cold.row_templates);
        assert_eq!(warm.internal_row_entries, cold.internal_row_entries);
        assert_eq!(warm.diagnostics, cold.diagnostics);
        assert!(warm.fretb == cold.fretb);
    }

    #[test]
    fn switching_preview_entries_cuts_off_unchanged_libraries_but_observes_transitive_edits() {
        let mut fs = MemoryPackageFs::new();
        library(
            &mut fs,
            "widgets",
            "widgets",
            "1.0.0",
            "[dependencies]\nbase={path='../base'}",
        );
        library(&mut fs, "base", "base", "1.0.0", "");
        fs.insert_text(
            "widgets/src/main.fret",
            "@fret(1)\nexport import { Widget } from \"base\"",
        );
        for entry in ["first", "second"] {
            fs.insert_text(format!("demo/src/{entry}.fret"), format!("@fret(1)\nimport {{ Widget }} from \"widgets\"\nexport component Main() {{ col {{ Widget()\n text(\"{entry}\") }} }}"));
        }
        let options = crate::CompileOptions::default().with_projected_library_entry(true);
        let mut db = QueryDb::new(4096);
        let mut previous = None;
        for (entry, changed) in [("first", 1), ("second", 1), ("second", 0)] {
            fs.insert_text("demo/fret.toml", format!("[package]\nname='demo'\nrole='app'\nversion='1.0.0'\nentry='src/{entry}.fret'\n[dependencies]\nwidgets={{path='../widgets'}}"));
            let before = db.revision();
            db.reset_stats();
            let output = db.compile_package_output(&fs, "demo", None, &options, None, &[], true);
            assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
            let cold = QueryDb::new(4096).compile_package_output(
                &fs,
                "demo",
                None,
                &options,
                None,
                &[],
                true,
            );
            assert_eq!(output.fretb, cold.fretb);
            assert_eq!(output.diagnostics, cold.diagnostics);
            if entry == "second" {
                assert_eq!(previous != output.fretb, changed == 1);
                assert_eq!(db.stats(Q::Parse).recomputes, changed);
                assert_eq!(db.stats(Q::CompiledLibrary).recomputes, changed);
                assert!(db.stats(Q::CompiledLibrary).hits >= 2);
                assert_eq!(before == db.revision(), changed == 0);
            }
            previous = output.fretb;
        }
        for body in ["text(\"edited\")", "missing_widget", "row"] {
            fs.insert_text(
                "base/src/main.fret",
                format!("@fret(1)\nexport component Widget() {{ {body} }}"),
            );
            let output = db.compile_package_output(&fs, "demo", None, &options, None, &[], true);
            let cold = QueryDb::new(4096).compile_package_output(
                &fs,
                "demo",
                None,
                &options,
                None,
                &[],
                true,
            );
            assert_eq!(output.fretb, cold.fretb);
            assert_eq!(output.diagnostics, cold.diagnostics);
            assert_eq!(output.fretb.is_none(), body == "missing_widget");
            assert_ne!(previous, output.fretb);
            previous = output.fretb;
        }
    }

    #[test]
    fn iterative_graph_order_handles_deep_chains_and_back_edges() {
        let count = 20_000;
        let mut chain: Vec<_> = (1..count).map(|next| vec![next]).collect();
        chain.push(Vec::new());
        let order = super::dependency_order(&chain, false).unwrap();
        assert_eq!(order.len(), count);
        assert_eq!(order.first(), Some(&(count - 1)));
        assert_eq!(order.last(), Some(&0));
        chain.last_mut().unwrap().push(1);
        assert_eq!(super::dependency_order(&chain, false), Err((count - 1, 1)));
    }

    #[test]
    fn discovers_parent_workspace_and_scoped_siblings() {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text("workspace/fret.toml", "[workspace]\nmembers=['member', 'new', 'old']\n[workspace.dependencies]\ninherited={path='shared'}");
        library(
            &mut fs,
            "workspace/member",
            "member",
            "1.0.0",
            "[dependencies]\ninherited={workspace=true}\nwidgets='^2'\n'@scope/sibling'='1'",
        );
        library(&mut fs, "workspace/shared", "inherited", "1.0.0", "");
        library(&mut fs, "workspace/new", "widgets", "2.1.0", "");
        library(&mut fs, "workspace/old", "widgets", "1.1.0", "");
        library(
            &mut fs,
            "workspace/@scope/sibling",
            "@scope/sibling",
            "1.0.0",
            "",
        );
        let resolved = resolve_packages(&fs, "workspace/member");
        let expected = crate::resolve_packages(&fs, "workspace/member");
        assert_eq!(resolved.manifests, expected.manifests);
        assert_eq!(resolved.dependencies, expected.dependencies);
        let project = QueryDb::default()
            .load_package_graph(&fs, "workspace/member", None)
            .unwrap();
        assert_eq!(project.packages_by_root.len(), 4);
        for root in [
            "workspace/new",
            "workspace/shared",
            "workspace/@scope/sibling",
        ] {
            assert!(project.packages_by_root.contains_key(root));
        }
    }

    #[test]
    fn rejects_invalid_package_edges_and_public_diamonds() {
        let mut fs = MemoryPackageFs::new();
        library(
            &mut fs,
            "root",
            "root",
            "1.0.0",
            "[dependencies]\nleft={path='../left'}\nright={path='../right'}",
        );
        library(
            &mut fs,
            "left",
            "left",
            "1.0.0",
            "[dependencies]\nwidget={path='../v1'}",
        );
        library(
            &mut fs,
            "right",
            "right",
            "1.0.0",
            "[dependencies]\nwidget={path='../v2'}",
        );
        library(&mut fs, "v1", "widget", "1.0.0", "");
        library(&mut fs, "v2", "widget", "2.0.0", "");
        let mut db = QueryDb::default();
        let mut check = |fs: &MemoryPackageFs, code| {
            let QueryError::PackageLoad(diagnostics) =
                db.load_package_graph(fs, "root", None).unwrap_err()
            else {
                panic!("expected package load diagnostics")
            };
            assert!(
                diagnostics.iter().any(|d| d.code == code),
                "{diagnostics:?}"
            );
        };
        check(&fs, "E615");
        library(
            &mut fs,
            "v2",
            "widget",
            "1.0.0",
            "[dependencies]\nroot={path='../root'}",
        );
        check(&fs, "E602");
        library(&mut fs, "right", "mismatch", "1.0.0", "");
        check(&fs, "E603");
        library(
            &mut fs,
            "right",
            "right",
            "1.0.0",
            "'./a/../b'='src/main.fret'",
        );
        check(&fs, "E603");
    }

    #[test]
    fn retains_full_dependency_usage_and_host_inputs() {
        let mut fs = MemoryPackageFs::new();
        library(
            &mut fs,
            "app",
            "app",
            "1.0.0",
            "[dependencies]\nstudio={path='../studio'}",
        );
        library(
            &mut fs,
            "studio",
            "studio",
            "1.0.0",
            "'./gallery'='src/gallery.fret'\n[dependencies]\nicons={path='../icons'}",
        );
        library(&mut fs, "icons", "icons", "1.0.0", "");
        fs.insert_text(
            "app/src/main.fret",
            "@fret(1)\nimport { Widget } from \"studio\"",
        );
        fs.insert_text(
            "studio/src/gallery.fret",
            "@fret(1)\nexport import { Widget } from \"icons\"",
        );
        let mut db = QueryDb::new(1024);
        let project = db
            .load_package_graph_with_options(
                &fs,
                "app",
                None,
                &Default::default(),
                None,
                &["custom::widget", "custom::widget"],
            )
            .unwrap();
        let studio = project.packages_by_name["studio"];
        let inputs = db.build_inputs(project.root).unwrap();
        assert!(
            !inputs
                .snapshots
                .contains_key(&project.files_by_path["studio/src/gallery.fret"])
        );
        assert!(inputs.specs[&studio].used_dependencies.contains("icons"));
        assert_eq!(inputs.host_tags(&db), ["custom::widget"]);
        let (catalogs, _) = inputs
            .catalogs(&db, project.root)
            .unwrap()
            .get(studio)
            .unwrap();
        assert!(catalogs.has_host_tag("custom::widget"));
    }

    #[test]
    fn import_suggestions_search_unopened_facades_and_reject_import_cycles() {
        let mut fs = MemoryPackageFs::new();
        library(
            &mut fs,
            "app",
            "app",
            "1.0.0",
            "[dependencies]\ncontrols={path='../controls'}",
        );
        library(&mut fs, "controls", "controls", "1.0.0", "");
        fs.insert_text(
            "app/src/main.fret",
            "@fret(1)\nexport component Main() { Widget() }",
        );
        fs.insert_text(
            "app/src/cycle.fret",
            "@fret(1)\nimport \"./main.fret\" as app\nexport component Widget() { row }",
        );
        let mut db = QueryDb::new(1024);
        let project = db.load_package_graph(&fs, "app", None).unwrap();
        let inputs = db.build_inputs(project.root).unwrap();
        assert!(
            !inputs
                .scopes
                .contains_key(&project.files_by_path["controls/src/main.fret"])
        );
        let mut suggestions = super::super::import_suggestions::ImportSuggestions::default();
        let from = project.files_by_path["app/src/main.fret"];
        let suggestion = suggestions
            .suggest(&fs, &mut db, &inputs, from, "Widget")
            .unwrap();
        assert_eq!(
            suggestion.edit.as_deref(),
            Some(r#"import { Widget } from "controls""#)
        );
    }
}
