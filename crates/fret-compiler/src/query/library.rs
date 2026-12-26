//! Immutable [`CompiledLibrary`] artifacts and HIR-only package graph loading on [`QueryDb`].

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::{
    FileId, Manifest, MemoKey, PackageId, PackageSpec, QueryDb, QueryError, QueryKind as Q, Value,
    extract,
};
use crate::model::Taint;
use crate::sema::component::canonical_nominal_id;
use crate::{
    Blake3Hasher, CompilerDiagnostic, DependencySpec, MANIFEST_FILENAME, PackageFs,
    PackageManifest, PackageRole, PublicTypeGraph, Severity, SlotContract, WorkspaceManifest,
    hir::{ItemKind, OwnerId},
    normalize_contained_path, parse_manifest,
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
}

impl QueryDb {
    /// Loads a package manifest graph and all reachable `.fret` modules into this session
    /// using ONLY `parse_manifest`, `normalize_contained_path`, and `QueryDb::item_tree`
    /// (zero CST access).
    pub fn load_package_graph(
        &mut self,
        fs: &dyn PackageFs,
        package_root: &str,
        workspace: Option<&WorkspaceManifest>,
    ) -> Result<LoadedProject, QueryError> {
        let mut loader = PackageGraphLoader::new(self, fs, workspace);
        loader.load(package_root)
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
        self.set_mount_profile(options.mount_profile);
        self.set_pack_mod(options.pack_mod);
        self.set_control_catalog(catalog);
        self.set_host_tags(host_tags.iter().map(|tag| (*tag).to_owned()).collect());
        let mut project = self.load_package_graph(fs, package_root, workspace)?;
        let (_, catalog_diagnostics) = self.load_package_catalogs(fs, project.root)?;
        project.load_diagnostics.extend(catalog_diagnostics);
        Ok(project)
    }

    pub(crate) fn load_package_catalogs(
        &self,
        fs: &dyn PackageFs,
        root: PackageId,
    ) -> Result<(crate::catalog::PackageCatalogs, Vec<CompilerDiagnostic>), QueryError> {
        let mut pending = vec![root];
        let mut reachable = BTreeSet::new();
        while let Some(package) = pending.pop() {
            if !reachable.insert(package) {
                continue;
            }
            let spec = self
                .package_spec(package)
                .ok_or(QueryError::MissingPackage(package))?;
            pending.extend(spec.dependencies.values().copied());
            pending.extend(spec.mod_target);
        }
        let packages = reachable
            .iter()
            .map(|id| {
                let spec = self
                    .package_spec(*id)
                    .ok_or(QueryError::MissingPackage(*id))?;
                Ok((*id, spec.root.clone(), spec.manifest.clone()))
            })
            .collect::<Result<Vec<_>, QueryError>>()?;
        let root_index = packages
            .iter()
            .position(|(id, _, _)| *id == root)
            .ok_or(QueryError::MissingPackage(root))?;
        let inputs = packages
            .iter()
            .map(|(_, package_root, manifest)| (package_root.clone(), manifest.clone()))
            .collect::<Vec<_>>();
        let (catalogs, diagnostics) = crate::catalog::PackageCatalogs::load_packages(
            fs,
            &inputs,
            root_index,
            self.control_catalog.0.as_ref(),
            &self.host_tags.0,
        );
        Ok((catalogs, diagnostics))
    }

    /// Compiles and returns the immutable [`CompiledLibrary`] for `package`, memoized on
    /// `QueryDb` with full demand-driven early cutoff.
    pub fn compiled_library(
        &mut self,
        package: PackageId,
    ) -> Result<Arc<CompiledLibrary>, QueryError> {
        self.request(|db| db.compiled_library_inner(package))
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
                out.insert(pkg, db.compiled_library_inner(pkg)?);
            }
            Ok(out)
        })
    }

    pub(super) fn compiled_library_inner(
        &mut self,
        package: PackageId,
    ) -> Result<Arc<CompiledLibrary>, QueryError> {
        let key = MemoKey::Package(Q::CompiledLibrary, package);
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
            let non_comp = self.module_non_component_diagnostics_inner(file)?;
            edges.push(MemoKey::File(Q::FilePath, file));
            edges.push(MemoKey::File(Q::ModuleScope, file));
            edges.push(MemoKey::File(Q::ModuleItemTable, file));
            edges.push(MemoKey::File(Q::ModuleDiagnostics, file));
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
                let summary = self.component_summary_inner(owner)?;
                edges.push(MemoKey::Item(Q::ComponentSummary, owner));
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
            let summary = self.component_summary_inner(owner)?;
            edges.push(MemoKey::Item(Q::ComponentSummary, owner));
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
    ) -> Result<Arc<[CompilerDiagnostic]>, QueryError> {
        let key = MemoKey::Package(Q::PackageErrors, package);
        if let Some(v) = self.current(key) {
            return Ok(extract!(v, ModuleDiagnostics));
        }
        let lib = self.compiled_library_inner(package)?;
        Ok(extract!(
            self.stage(
                key,
                &[MemoKey::Package(Q::CompiledLibrary, package)],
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
            ..
        } => {
            h.update(&[5]);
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
            owner, root_caps, ..
        } => {
            h.update(&[9, *root_caps]);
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

struct LoadedPkgRecord {
    root: String,
    manifest: PackageManifest,
    dependencies: BTreeMap<String, PackageId>,
    mod_target: Option<PackageId>,
    entry: Option<FileId>,
    exports: BTreeMap<String, FileId>,
    files: BTreeMap<FileId, String>,
}

struct PackageGraphLoader<'a> {
    db: &'a mut QueryDb,
    fs: &'a dyn PackageFs,
    workspace: Option<&'a WorkspaceManifest>,
    pkgs_by_root: BTreeMap<String, PackageId>,
    pkgs: BTreeMap<PackageId, LoadedPkgRecord>,
    files_by_path: BTreeMap<String, FileId>,
    file_owner: BTreeMap<FileId, PackageId>,
    file_manifests: BTreeMap<FileId, BTreeMap<String, FileId>>,
    diagnostics: Vec<CompilerDiagnostic>,
}

impl<'a> PackageGraphLoader<'a> {
    fn new(
        db: &'a mut QueryDb,
        fs: &'a dyn PackageFs,
        workspace: Option<&'a WorkspaceManifest>,
    ) -> Self {
        Self {
            db,
            fs,
            workspace,
            pkgs_by_root: BTreeMap::new(),
            pkgs: BTreeMap::new(),
            files_by_path: BTreeMap::new(),
            file_owner: BTreeMap::new(),
            file_manifests: BTreeMap::new(),
            diagnostics: Vec::new(),
        }
    }

    fn load(&mut self, package_root: &str) -> Result<LoadedProject, QueryError> {
        let root_norm = normalize_lexical_path(package_root);
        let root_id = self.load_package_recursive(&root_norm)?;

        // Load entry and facade modules for every package in deterministic PackageId order.
        let pkg_ids: Vec<PackageId> = self.pkgs.keys().copied().collect();
        let mut pending_files: Vec<FileId> = Vec::new();
        for pkg_id in &pkg_ids {
            let (root, entry, exports) = {
                let rec = self.pkgs.get(pkg_id).ok_or(QueryError::InconsistentValue)?;
                (
                    rec.root.clone(),
                    rec.manifest.entry.clone(),
                    rec.manifest.exports.clone(),
                )
            };
            if let Some(entry_rel) = entry {
                let fid = self.load_file(*pkg_id, &root, &entry_rel)?;
                if let Some(rec) = self.pkgs.get_mut(pkg_id) {
                    rec.entry = Some(fid);
                }
                pending_files.push(fid);
            }
            for (subpath, rel) in exports {
                let fid = self.load_file(*pkg_id, &root, &rel)?;
                if let Some(rec) = self.pkgs.get_mut(pkg_id) {
                    rec.exports.insert(subpath, fid);
                }
                pending_files.push(fid);
            }
        }

        // Iteratively discover imports purely via QueryDb::item_tree (zero CST!).
        let mut expanded = BTreeSet::new();
        while let Some(fid) = pending_files.pop() {
            if !expanded.insert(fid) {
                continue;
            }
            let tree = self.db.item_tree(fid)?;
            let import_paths: Vec<String> = tree.imports().map(|(_, p)| p.to_owned()).collect();
            let pkg_id = self
                .file_owner
                .get(&fid)
                .copied()
                .ok_or(QueryError::InconsistentValue)?;
            let mut bindings = BTreeMap::new();
            for spec in import_paths {
                let target_fid = self.resolve_import_file(pkg_id, fid, &spec)?;
                bindings.insert(spec, target_fid);
                if !expanded.contains(&target_fid) {
                    pending_files.push(target_fid);
                }
            }
            self.file_manifests.insert(fid, bindings);
        }

        // Register all manifests and package specs into QueryDb.
        for (&fid, bindings) in &self.file_manifests {
            let pkg_id = self
                .file_owner
                .get(&fid)
                .copied()
                .ok_or(QueryError::InconsistentValue)?;
            self.db
                .set_manifest(fid, Manifest::new(pkg_id, bindings.clone()));
        }
        let mut packages_by_name = BTreeMap::new();
        for (&pkg_id, rec) in &self.pkgs {
            packages_by_name.insert(rec.manifest.name.clone(), pkg_id);
            let spec = PackageSpec {
                root: rec.root.clone(),
                manifest: Some(Arc::new(rec.manifest.clone())),
                resources: resource_inputs(self.fs, &rec.root, &rec.manifest),
                name: rec.manifest.name.clone(),
                role: rec.manifest.role,
                entry: rec.entry,
                exports: rec.exports.clone(),
                files: rec.files.clone(),
                dependencies: rec.dependencies.clone(),
                mod_target: rec.mod_target,
            };
            self.db.set_package(pkg_id, spec);
        }

        Ok(LoadedProject {
            root: root_id,
            packages_by_root: self.pkgs_by_root.clone(),
            packages_by_name,
            files_by_path: self.files_by_path.clone(),
            load_diagnostics: self.diagnostics.clone(),
        })
    }

    fn load_package_recursive(&mut self, root: &str) -> Result<PackageId, QueryError> {
        if let Some(&id) = self.pkgs_by_root.get(root) {
            return Ok(id);
        }
        let manifest_path = join_rel(root, MANIFEST_FILENAME);
        let text = self.fs.read_utf8(&manifest_path).ok_or_else(|| {
            QueryError::PackageLoad(vec![CompilerDiagnostic::error(
                "E601",
                &manifest_path,
                None,
                format!("manifest `{manifest_path}` not found"),
            )])
        })?;
        let (manifest_opt, _ws_opt, diags) =
            parse_manifest(self.fs, &manifest_path, &text, self.workspace);
        self.diagnostics.extend(diags);
        let manifest =
            manifest_opt.ok_or_else(|| QueryError::PackageLoad(self.diagnostics.clone()))?;
        let id = if let Some(&id) = self.db.package_ids.get(root) {
            id
        } else {
            while self
                .db
                .packages
                .contains_key(&PackageId::new(self.db.next_pkg))
                || self
                    .db
                    .manifests
                    .values()
                    .any(|m| m.package().raw() == self.db.next_pkg)
            {
                self.db.next_pkg += 1;
            }
            let id = PackageId::new(self.db.next_pkg);
            self.db.next_pkg += 1;
            self.db.package_ids.insert(root.to_owned(), id);
            id
        };
        self.pkgs_by_root.insert(root.to_owned(), id);

        let dep_specs = manifest.dependencies.clone();
        let mod_target_spec = manifest.mod_target.clone();
        self.pkgs.insert(
            id,
            LoadedPkgRecord {
                root: root.to_owned(),
                manifest,
                dependencies: BTreeMap::new(),
                mod_target: None,
                entry: None,
                exports: BTreeMap::new(),
                files: BTreeMap::new(),
            },
        );

        let mut deps = BTreeMap::new();
        for (dep_name, dep_spec) in &dep_specs {
            if mod_target_spec
                .as_ref()
                .is_some_and(|t| t.target == *dep_name)
            {
                continue;
            }
            if let Some(dep_root) = self.resolve_dep_root(root, dep_name, Some(dep_spec)) {
                let dep_id = self.load_package_recursive(&dep_root)?;
                deps.insert(dep_name.clone(), dep_id);
            }
        }
        let mut mod_target = None;
        if let Some(target) = &mod_target_spec
            && let Some(target_root) =
                self.resolve_dep_root(root, &target.target, dep_specs.get(&target.target))
        {
            let tid = self.load_package_recursive(&target_root)?;
            mod_target = Some(tid);
        }
        if let Some(rec) = self.pkgs.get_mut(&id) {
            rec.dependencies = deps;
            rec.mod_target = mod_target;
        }
        Ok(id)
    }

    fn resolve_dep_root(
        &self,
        pkg_root: &str,
        name: &str,
        spec: Option<&DependencySpec>,
    ) -> Option<String> {
        let ws_spec = self.workspace.and_then(|ws| ws.dependencies.get(name));
        let inherits = spec.is_some_and(|s| s.workspace) || spec.is_none();
        let effective = if inherits { ws_spec } else { spec };
        if let Some(path) = effective.and_then(|s| s.path.as_deref()) {
            let base = if inherits { "" } else { pkg_root };
            return Some(resolve_relative_dir(base, path));
        }
        let parent = parent_dir(pkg_root).unwrap_or("");
        Some(resolve_relative_dir(parent, name))
    }

    fn load_file(
        &mut self,
        pkg_id: PackageId,
        pkg_root: &str,
        rel_path: &str,
    ) -> Result<FileId, QueryError> {
        let full_path = join_rel(pkg_root, rel_path);
        if let Some(&existing) = self.files_by_path.get(&full_path) {
            return Ok(existing);
        }
        let source: Arc<str> = if let Some(shared) = self.fs.shared_source(&full_path) {
            shared
        } else if let Some(text) = self.fs.read_utf8(&full_path) {
            Arc::from(text)
        } else {
            return Err(QueryError::PackageLoad(vec![CompilerDiagnostic::error(
                "E603",
                &full_path,
                None,
                format!("source module `{full_path}` is missing"),
            )]));
        };
        let fid = if let Some(&id) = self.db.file_ids.get(&full_path) {
            id
        } else {
            while self
                .db
                .sources
                .contains_key(&FileId::new(self.db.next_file))
                || self
                    .db
                    .manifests
                    .contains_key(&FileId::new(self.db.next_file))
                || self
                    .db
                    .file_paths
                    .contains_key(&FileId::new(self.db.next_file))
            {
                self.db.next_file += 1;
            }
            let id = FileId::new(self.db.next_file);
            self.db.next_file += 1;
            self.db.file_ids.insert(full_path.clone(), id);
            id
        };
        self.files_by_path.insert(full_path.clone(), fid);
        self.file_owner.insert(fid, pkg_id);
        if let Some(rec) = self.pkgs.get_mut(&pkg_id) {
            rec.files.insert(fid, full_path.clone());
        }
        self.db.set_file_path(fid, full_path);
        self.db.set_source(fid, source);
        Ok(fid)
    }

    fn resolve_import_file(
        &mut self,
        pkg_id: PackageId,
        from_file: FileId,
        spec: &str,
    ) -> Result<FileId, QueryError> {
        let (pkg_root, deps, mod_target) = {
            let rec = self
                .pkgs
                .get(&pkg_id)
                .ok_or(QueryError::InconsistentValue)?;
            (rec.root.clone(), rec.dependencies.clone(), rec.mod_target)
        };
        if spec.starts_with("./") || spec.starts_with("../") {
            let from_path = self.db.file_path(from_file);
            let src_root = join_rel(&pkg_root, "src");
            let prefix = if src_root.is_empty() {
                String::new()
            } else {
                format!("{src_root}/")
            };
            let rel_in_pkg = if let Some(rel) = from_path.strip_prefix(&prefix) {
                let rel_dir = parent_dir(rel).unwrap_or("");
                let normalized = normalize_contained_path(self.fs, &src_root, rel_dir, spec)
                    .map_err(|_| QueryError::MissingImport(from_file, spec.to_owned()))?;
                join_rel("src", &normalized)
            } else {
                let pkg_prefix = if pkg_root.is_empty() {
                    String::new()
                } else {
                    format!("{pkg_root}/")
                };
                let rel = from_path.strip_prefix(&pkg_prefix).unwrap_or(&from_path);
                let rel_dir = parent_dir(rel).unwrap_or("");
                normalize_contained_path(self.fs, &pkg_root, rel_dir, spec)
                    .map_err(|_| QueryError::MissingImport(from_file, spec.to_owned()))?
            };
            return self.load_file(pkg_id, &pkg_root, &rel_in_pkg);
        }

        let (dep_name, subpath) = split_package_import(spec)
            .ok_or_else(|| QueryError::MissingImport(from_file, spec.to_owned()))?;
        let dep_pkg_id = deps
            .get(dep_name)
            .copied()
            .or_else(|| {
                mod_target.filter(|tid| {
                    self.pkgs
                        .get(tid)
                        .is_some_and(|r| r.manifest.name == dep_name)
                })
            })
            .ok_or_else(|| QueryError::MissingImport(from_file, spec.to_owned()))?;
        let target_fid = self
            .pkgs
            .get(&dep_pkg_id)
            .and_then(|r| r.exports.get(&subpath))
            .copied()
            .ok_or_else(|| QueryError::MissingImport(from_file, spec.to_owned()))?;
        Ok(target_fid)
    }
}

fn split_package_import(spec: &str) -> Option<(&str, String)> {
    if spec.starts_with('@') {
        let mut parts = spec.splitn(3, '/');
        let scope = parts.next()?;
        let pkg = parts.next()?;
        if scope.len() <= 1 || pkg.is_empty() {
            return None;
        }
        let name_len = scope.len() + 1 + pkg.len();
        let name = &spec[..name_len];
        let subpath = match parts.next() {
            None => ".".to_owned(),
            Some(rest) if !rest.is_empty() => format!("./{rest}"),
            Some(_) => return None,
        };
        Some((name, subpath))
    } else {
        let mut parts = spec.splitn(2, '/');
        let pkg = parts.next()?;
        if pkg.is_empty() {
            return None;
        }
        let subpath = match parts.next() {
            None => ".".to_owned(),
            Some(rest) if !rest.is_empty() => format!("./{rest}"),
            Some(_) => return None,
        };
        Some((pkg, subpath))
    }
}

fn normalize_lexical_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn resolve_relative_dir(base: &str, rel: &str) -> String {
    let joined = join_rel(base, rel);
    normalize_lexical_path(&joined)
}

fn join_rel(base: &str, rel: &str) -> String {
    let base = base.trim_matches('/');
    let rel = rel.trim_start_matches("./").trim_matches('/');
    if base.is_empty() {
        rel.to_owned()
    } else if rel.is_empty() {
        base.to_owned()
    } else {
        format!("{base}/{rel}")
    }
}

fn parent_dir(path: &str) -> Option<&str> {
    let trimmed = path.trim_matches('/');
    match trimmed.rsplit_once('/') {
        Some((parent, _)) => Some(parent),
        None if !trimmed.is_empty() => Some(""),
        None => None,
    }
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
        let dir = parent_dir(&spec.canonical).unwrap_or_default();
        paths.extend(
            spec.locales
                .iter()
                .map(|l| join_rel(dir, &format!("{l}.ftl"))),
        );
    }
    paths
        .into_iter()
        .filter_map(|path| {
            let normalized = normalize_contained_path(fs, root, "", &path).ok()?;
            let bytes = fs.read_bytes(&join_rel(root, &normalized))?;
            Some((path, Arc::from(bytes)))
        })
        .collect()
}
