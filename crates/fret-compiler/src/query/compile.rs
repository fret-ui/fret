//! Full [`crate::CompileOutput`] assembly over [`QueryDb`] and Arena HIR queries.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::{
    AbiSnapshot, CompileOptions, CompileOutput, CompilerDiagnostic, EmitSource, MANIFEST_FILENAME,
    ManifestUsageReport, MaterialShaderRef, MaterialShaderSite, NodeSource, PackageFs, PackageRole,
    ProjectedSource, PublicInterfaceModel, Severity, SourceModuleLink, WorkspaceManifest,
    catalog::ControlCatalog,
    hir::{HirArg, HirAttr, HirExpr, HirStmt, OwnerId},
    lint_manifest, manifest_path,
    model::resources::{asset_glob_matches, asset_kind, asset_size},
    sema::{self, ConstValue as V, HirResolver},
};

impl QueryDb {
    /// Loads `package_root/fret.toml` and its source closure and compiles a full
    /// [`CompileOutput`] via the Arena HIR query pipeline, reusing memoized query
    /// results across calls on this `QueryDb`.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn compile_package_output(
        &mut self,
        fs: &dyn PackageFs,
        package_root: &str,
        workspace: Option<&WorkspaceManifest>,
        opts: &CompileOptions,
        catalog: Option<&ControlCatalog>,
        host_tags: &[&str],
        collect_contracts: bool,
    ) -> CompileOutput {
        let loaded = match self.load_package_graph_with_options(
            fs,
            package_root,
            workspace,
            opts,
            catalog.cloned(),
            host_tags,
        ) {
            Ok(project) => project,
            Err(error) => {
                return CompileOutput {
                    diagnostics: self.query_error_diagnostics(error, package_root),
                    ..CompileOutput::default()
                };
            }
        };
        self.compile_project(&loaded, opts, collect_contracts, Some(fs))
    }

    /// Compiles a previously loaded [`LoadedProject`] into a full [`CompileOutput`],
    /// reusing memoized queries and inputs already registered on this `QueryDb`.
    #[must_use]
    pub fn compile_loaded_project_output(
        &mut self,
        project: &LoadedProject,
        opts: &CompileOptions,
        collect_contracts: bool,
    ) -> CompileOutput {
        self.compile_project(project, opts, collect_contracts, None)
    }

    fn compile_project(
        &mut self,
        project: &LoadedProject,
        opts: &CompileOptions,
        collect_contracts: bool,
        fs: Option<&dyn PackageFs>,
    ) -> CompileOutput {
        self.with_request(|db| db.compile_project_inner(project, opts, collect_contracts, fs))
    }

    fn compile_project_inner(
        &mut self,
        project: &LoadedProject,
        opts: &CompileOptions,
        collect_contracts: bool,
        fs: Option<&dyn PackageFs>,
    ) -> CompileOutput {
        let CompileOptions {
            mount_profile,
            pack_mod,
            projected_library_entry,
            lints: _,
        } = *opts;
        self.set_mount_profile(mount_profile);
        self.set_pack_mod(pack_mod);

        let mut output = CompileOutput {
            diagnostics: self.load_diagnostics(project),
            ..CompileOutput::default()
        };

        let root = project.root;
        let Some(mut root_spec) = self.package_spec(root).cloned() else {
            output.diagnostics.push(CompilerDiagnostic::error(
                "E601",
                MANIFEST_FILENAME,
                None,
                "root package specification is missing from query session",
            ));
            return output;
        };
        let mut changed = root_spec.projected_library_entry != projected_library_entry;
        root_spec.projected_library_entry = projected_library_entry;
        if fs.is_none()
            && let Some(manifest) = &mut root_spec.manifest
        {
            let mut diagnostics = Vec::new();
            let lints =
                project
                    .root_lints
                    .resolve(&manifest_path(&root_spec.root), opts, &mut diagnostics);
            if diagnostics.iter().any(|d| d.severity == Severity::Error) {
                output.diagnostics = diagnostics;
                return output;
            }
            output
                .diagnostics
                .splice(..project.root_diagnostics_end, diagnostics);
            if manifest.lints != lints {
                Arc::make_mut(manifest).lints = lints;
                changed = true;
            }
        }
        if changed {
            self.set_package(root, root_spec.clone());
        }
        let Some(root_manifest) = root_spec.manifest.clone() else {
            output.diagnostics.push(CompilerDiagnostic::error(
                "E601",
                manifest_path(&root_spec.root),
                None,
                "root package manifest is missing from query session",
            ));
            return output;
        };

        output.lints = root_manifest.lints.clone();

        if collect_contracts {
            output.source_links = self.build_source_links(project);
        }

        let mut inputs = match self.request(|db| db.build_inputs(root)) {
            Ok(inputs) => inputs,
            Err(error) => {
                output
                    .diagnostics
                    .extend(self.query_error_diagnostics(error, &root_spec.root));
                return output;
            }
        };

        let mut suggestions = super::import_suggestions::ImportSuggestions::default();
        for (file, tag, mut error) in sema::tags::unresolved(&inputs) {
            if let Some(suggestion) =
                fs.and_then(|fs| suggestions.suggest(fs, self, &inputs, file, &tag))
            {
                error.message.push_str(&suggestion.detail);
                error.suggestion = suggestion.edit;
            }
            output.diagnostics.push(error);
        }
        let lut = match self.request(|db| db.specialize(root, &inputs)) {
            Ok(lut) => lut,
            Err(error) => {
                output
                    .diagnostics
                    .extend(self.query_error_diagnostics(error, &root_spec.root));
                // Specialization can fail before the lint report has merged
                // the semantic diagnostics already produced for this package.
                if let Some(library) = inputs.libraries.get(&root) {
                    output.diagnostics.extend_from_slice(&library.diagnostics);
                    sema::sort_dedup_diagnostics(&mut output.diagnostics);
                }
                return output;
            }
        };

        let report = match self.request(|db| db.lint_package_inner(root, &inputs, &lut)) {
            Ok(report) => report,
            Err(error) => {
                output
                    .diagnostics
                    .extend(self.query_error_diagnostics(error, &root_spec.root));
                return output;
            }
        };
        output.diagnostics.extend_from_slice(report.diagnostics());

        // Collect dependency error diagnostics (matching backend::rom).
        let ctx = self.catalog_ctx_for_root(root);
        for &dep_pkg in &inputs.package_order[1..] {
            match self.request(|db| db.package_errors_inner(dep_pkg, ctx)) {
                Ok(errors) => output.diagnostics.extend(errors.iter().cloned()),
                Err(error) => output
                    .diagnostics
                    .extend(self.query_error_diagnostics(error, &root_spec.root)),
            }
        }

        for diagnostic in &mut output.diagnostics {
            if diagnostic.code == "E205"
                && diagnostic.message == "unknown action or event payload argument"
            {
                diagnostic.span = payload_argument_span(&inputs, diagnostic).or(diagnostic.span);
            }
        }

        // Compute per-package ManifestUsageReport and run manifest hygiene lints.
        let mut prepared = match self.prepare_rom(root, &mut inputs) {
            Ok(prepared) => prepared,
            Err(error) => {
                output
                    .diagnostics
                    .extend(self.query_error_diagnostics(error, &root_spec.root));
                return output;
            }
        };
        let ready = prepared.inputs();
        let mut usage_by_pkg = collect_package_usage(ready);
        let emitted_files = emission_file_closure(ready, root);
        let mut resolved_paths = BTreeMap::new();
        let extra = crate::hir_emit::resources::source_assets(
            ready,
            fs,
            &emitted_files,
            &mut usage_by_pkg,
            &mut output.diagnostics,
            &mut resolved_paths,
        );
        ready.extra_assets = extra;
        ready.asset_paths = resolved_paths;
        if let Some(root_usage) = usage_by_pkg.get(&root) {
            output.usage = root_usage.clone();
        }
        let partial_host_libraries = compute_partial_host_libraries(ready, root, &emitted_files);

        for (pkg_id, pkg_spec) in ready.ordered_specs() {
            let Some(manifest) = pkg_spec.manifest.as_ref() else {
                continue;
            };
            let mut usage = usage_by_pkg.get(&pkg_id).cloned().unwrap_or_default();
            for &file in pkg_spec
                .files
                .keys()
                .filter(|file| !ready.snapshots.contains_key(file))
            {
                if let Ok(tree) = self.item_tree(file) {
                    usage.used_dependencies.extend(
                        tree.imports()
                            .filter_map(|(_, path)| package_name_from_import(path))
                            .filter(|name| manifest.dependencies.contains_key(*name))
                            .map(str::to_owned),
                    );
                }
            }
            let path = manifest_path(&pkg_spec.root);
            if manifest.role != PackageRole::App || root_manifest.role != PackageRole::Mod {
                let is_dependency_library = pkg_id != root && manifest.role == PackageRole::Library;
                let partial_app_library = is_dependency_library
                    && root_manifest.role == PackageRole::App
                    && pkg_spec
                        .files
                        .keys()
                        .any(|fid| !emitted_files.contains(fid));
                let check_unused_asset_globs =
                    !partial_host_libraries.contains(&pkg_id) && !partial_app_library;
                output.diagnostics.extend(
                    lint_manifest(manifest, &usage, &path)
                        .into_iter()
                        .filter(|d| {
                            (check_unused_asset_globs || d.code != "unused_asset_glob")
                                && (!is_dependency_library || d.code != "unused_i18n_key")
                        }),
                );
            }
        }

        if output
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            return output;
        }

        if root_manifest.role == PackageRole::Library {
            let Some(asset_paths) = check_library_resources(ready, &opts.mount_profile) else {
                output.diagnostics.push(CompilerDiagnostic::error(
                    "W603",
                    manifest_path(&root_spec.root),
                    None,
                    "decoded assets exceed the ABI atlas byte limit",
                ));
                return output;
            };
            let _ = self.populate_interface_snapshots(ready);
            if collect_contracts {
                output.component_contracts = crate::component_contracts::from_hir_inputs(ready);
            }
            let interface = crate::hir_emit::library::library_interface(ready, root);
            output.library_api_snapshot = Some(interface.library_snapshot());
            output.public_interface = Some(interface);
            output.asset_paths = asset_paths;
            output.material_shaders =
                crate::hir_emit::material_meta::collect_library_material_shaders(
                    ready,
                    &mut output.diagnostics,
                );
            return output;
        }

        // App or Mod: run/reuse memoized position-independent `Product`.
        let product = match if ready.extra_assets.is_empty() && ready.asset_paths.is_empty() {
            self.request(|db| db.rom_from_inputs(prepared, &lut))
        } else {
            lut.freeze_a(ready)
                .and_then(|legacy| crate::hir_emit::encode(root, ready, &legacy))
                .map(Arc::new)
        } {
            Ok(product) => product,
            Err(error) => {
                let mut diags = self.query_error_diagnostics(error, &root_spec.root);
                let root_manifest_path = manifest_path(&root_spec.root);
                for d in &mut diags {
                    if d.path == MANIFEST_FILENAME && root_manifest_path != MANIFEST_FILENAME {
                        d.path = root_manifest_path.clone();
                    }
                }
                output.diagnostics.extend(diags);
                return output;
            }
        };

        let _ = self.populate_interface_snapshots(&mut inputs);
        if collect_contracts {
            output.component_contracts = crate::component_contracts::from_hir_inputs(&inputs);
        }
        if root_manifest.role == PackageRole::App {
            output.public_interface = Some(PublicInterfaceModel::from_hir(&inputs, root));
        }
        output.asset_paths = product.asset_paths.clone();
        output.material_shaders = self.resolve_material_shaders(&product.material_shaders);

        // Mod archive packing & E606 atlas sprite gate.
        let fretpak = if root_manifest.role == PackageRole::Mod && opts.pack_mod {
            if let Some(atlas_path) = product.atlas_references.first() {
                output.diagnostics.push(CompilerDiagnostic::error(
                    "E606",
                    manifest_path(&root_spec.root),
                    None,
                    format!(
                        "packing atlas sprite `{atlas_path}` requires a standalone encoded image"
                    ),
                ));
                return output;
            }
            match if inputs.extra_assets.is_empty() && inputs.asset_paths.is_empty() {
                self.emit_project_archive(root)
            } else {
                crate::emit::container::archive(
                    &product.bytes,
                    product.assets.iter().cloned(),
                    &opts.mount_profile,
                )
                .map(Arc::from)
                .map_err(crate::hir_emit::error)
            } {
                Ok(archive) => Some(archive.to_vec()),
                Err(error) => {
                    let mut diags = self.query_error_diagnostics(error, &root_spec.root);
                    let root_manifest_path = manifest_path(&root_spec.root);
                    for d in &mut diags {
                        if d.path == MANIFEST_FILENAME && root_manifest_path != MANIFEST_FILENAME {
                            d.path = root_manifest_path.clone();
                        }
                    }
                    output.diagnostics.extend(diags);
                    return output;
                }
            }
        } else {
            None
        };

        if root_manifest.role == PackageRole::Mod {
            let near = crate::emit::near_mod_quotas(
                &product.admission,
                product.bytes.len(),
                fretpak.as_ref().map_or(0, Vec::len),
            );
            if !near.is_empty() {
                output.diagnostics.extend(CompilerDiagnostic::from_lint(
                    &root_manifest.lints,
                    "mod_quota_near_default_profile",
                    manifest_path(&root_spec.root),
                    None,
                    format!(
                        "Mod exceeds 80% of the default limits for {}",
                        near.join(", ")
                    ),
                ));
            }
        }

        if output
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error)
        {
            output.fretb = Some(product.bytes.to_vec());
            output.fretpak = fretpak;
            output.host_types = product.host_types.clone();
            output.node_sources = self.resolve_node_sources(&product.node_sources);
            output.global_sources = product.global_sources.clone();
            output.projected_sources = self.resolve_projected_sources(&product.projected_sources);
            output.emit_sources = self.resolve_emit_sources(&product.emit_sources);
            output.row_templates = product.row_templates.clone();
            output.internal_row_entries = product.internal_row_entries.clone();
            output.icon_assets = product.icon_assets.clone();
            if root_manifest.role == PackageRole::App {
                output.abi_snapshot = Some(
                    AbiSnapshot {
                        host_schema_hash: product.host_schema_hash,
                        presentation_hash: product.presentation_hash,
                        export_parts: product.export_parts.clone(),
                        exported_tokens: product.exported_tokens.clone(),
                        host_slots: product.host_slots.clone(),
                        materials: Some(product.materials.clone()),
                        ..AbiSnapshot::default()
                    }
                    .with_entries(output.public_interface.as_ref()),
                );
            }
        }

        output
    }

    fn query_error_diagnostics(
        &mut self,
        error: QueryError,
        package_root: &str,
    ) -> Vec<CompilerDiagnostic> {
        match error {
            QueryError::PackageLoad(diags) => diags,
            QueryError::Frontend(file, _) => {
                let path = self.file_path(file);
                self.syntax_diagnostics(
                    file,
                    &path,
                    self.package_spec(self.package(file))
                        .map_or(PackageRole::App, |p| p.role),
                )
                .unwrap_or_else(|_| {
                    vec![CompilerDiagnostic::error(
                        "E101",
                        path,
                        None,
                        "module failed to parse",
                    )]
                })
            }
            QueryError::MissingImport(file, spec) => {
                let path = self.file_path(file);
                vec![CompilerDiagnostic::error(
                    "E603",
                    path,
                    None,
                    if package_name_from_import(&spec)
                        .is_some_and(|name| name != spec && !name.starts_with('.'))
                    {
                        format!("`{spec}` is missing from the package's `[exports]`")
                    } else {
                        format!("unresolved import `{spec}`")
                    },
                )]
            }
            QueryError::Visibility { file, name } => {
                let path = self.file_path(file);
                vec![CompilerDiagnostic::error(
                    "E603",
                    path,
                    None,
                    format!("`{name}` is not exported at the required visibility"),
                )]
            }
            QueryError::Cycle(cycle) => {
                let path = cycle
                    .iter()
                    .rev()
                    .nth(1)
                    .map(|(_, file)| self.file_path(*file))
                    .unwrap_or_else(|| manifest_path(package_root));
                let chain = cycle
                    .iter()
                    .map(|(_, file)| self.file_path(*file))
                    .collect::<Vec<_>>()
                    .join(" -> ");
                vec![CompilerDiagnostic::error(
                    "E602",
                    path,
                    None,
                    format!("cyclic import detected: {chain}"),
                )]
            }
            QueryError::MissingSource(file) => vec![CompilerDiagnostic::error(
                "E603",
                self.file_path(file),
                None,
                "source module is missing from query session",
            )],
            QueryError::MissingPackage(_) => vec![CompilerDiagnostic::error(
                "E601",
                manifest_path(package_root),
                None,
                "package manifest is missing from query session",
            )],
            QueryError::Arena(_) | QueryError::InconsistentValue => {
                vec![CompilerDiagnostic::error(
                    "W603",
                    manifest_path(package_root),
                    None,
                    "compiler internal query or arena limit exceeded",
                )]
            }
        }
    }

    fn build_source_links(&self, project: &LoadedProject) -> BTreeMap<String, SourceModuleLink> {
        let mut links = BTreeMap::new();
        for (path, &fid) in &project.files_by_path {
            let Some(manifest) = self.manifests.get(&fid) else {
                continue;
            };
            let Some(pkg_spec) = self.package_spec(manifest.package()) else {
                continue;
            };
            let imports = crate::collect_btree_map(
                manifest
                    .paths()
                    .iter()
                    .map(|(spec, &target)| (spec.clone(), self.file_path(target))),
            );
            links.insert(
                path.clone(),
                SourceModuleLink {
                    package: pkg_spec.name.clone(),
                    package_root: pkg_spec.root.clone(),
                    imports,
                },
            );
        }
        links
    }

    fn populate_interface_snapshots(&mut self, inputs: &mut Inputs) -> Result<(), QueryError> {
        let mut needed: BTreeSet<FileId> = crate::collect_btree_set(
            inputs
                .specs
                .values()
                .flat_map(|spec| spec.exports.values().copied())
                .filter(|file| !inputs.snapshots.contains_key(file)),
        );
        for (&owner, contract) in &inputs.contracts {
            if !inputs.snapshots.contains_key(&owner.file) {
                needed.insert(owner.file);
            }
            if let Some(fr) = &contract.forwarded_root
                && !inputs.paths.contains_key(&fr.file)
            {
                needed.insert(fr.file);
            }
        }
        if needed.is_empty() {
            return Ok(());
        }
        self.request(|db| {
            use std::collections::btree_map::Entry;
            for file in needed {
                inputs
                    .paths
                    .entry(file)
                    .or_insert_with(|| db.file_path(file));
                if let Entry::Vacant(e) = inputs.snapshots.entry(file) {
                    let snap = crate::hir::ModuleSnapshot::new(file, db.lower(file)?);
                    e.insert(snap);
                }
                if let Entry::Vacant(e) = inputs.scopes.entry(file) {
                    e.insert(db.module_scope_inner(file)?);
                }
                if let Entry::Vacant(e) = inputs.tables.entry(file) {
                    e.insert(db.module_item_table_inner(file)?);
                }
            }
            Ok(())
        })
    }

    fn resolve_node_sources(
        &mut self,
        sites: &[crate::hir_emit::NodeSourceSite],
    ) -> Vec<NodeSource> {
        let mut out = Vec::with_capacity(sites.len());
        let mut positions: BTreeMap<FileId, Vec<(u32, usize)>> = BTreeMap::new();
        for site in sites {
            let Ok(lower) = self.lower(site.origin.file) else {
                continue;
            };
            let snap = hir::ModuleSnapshot::new(site.origin.file, lower);
            let span = match site.node {
                Some(node_id) => sema::checked_span(&snap, site.origin, node_id),
                None => sema::owner_span(&snap, site.origin),
            };
            let Some(span) = span else {
                continue;
            };
            let idx = out.len();
            positions
                .entry(site.origin.file)
                .or_default()
                .push((span.0, idx));
            out.push(NodeSource {
                position: (1, 1),
                component: site.component.clone(),
                handle: site.handle.clone(),
                owner: site.owner,
                record: site.record,
                path: self.file_path(site.origin.file),
                span,
            });
        }
        for (file, mut file_sites) in positions {
            let text = self
                .sources
                .get(&file)
                .map(|(s, _)| s.as_ref())
                .unwrap_or("");
            file_sites.sort_unstable();
            let (mut cursor, mut line, mut column) = (0usize, 1u32, 1u32);
            for (start, idx) in file_sites {
                let start = start as usize;
                if let Some(slice) = text.get(cursor..start) {
                    for ch in slice.chars() {
                        if ch == '\n' {
                            line += 1;
                            column = 1;
                        } else {
                            column += 1;
                        }
                    }
                }
                if let Some(entry) = out.get_mut(idx) {
                    entry.position = (line, column);
                }
                cursor = start;
            }
        }
        out
    }

    fn resolve_projected_sources(&mut self, owners: &[OwnerId]) -> Vec<ProjectedSource> {
        let mut out = Vec::with_capacity(owners.len());
        for &origin in owners {
            let Ok(lower) = self.lower(origin.file) else {
                continue;
            };
            let snap = hir::ModuleSnapshot::new(origin.file, lower);
            let Some(span) = sema::owner_span(&snap, origin) else {
                continue;
            };
            out.push(ProjectedSource {
                path: self.file_path(origin.file),
                span,
            });
        }
        out
    }

    fn resolve_emit_sources(
        &mut self,
        sites: &[crate::hir_emit::EmitSourceSite],
    ) -> Vec<EmitSource> {
        let mut out = Vec::with_capacity(sites.len());
        for site in sites {
            let Ok(lower) = self.lower(site.origin.file) else {
                continue;
            };
            let snap = hir::ModuleSnapshot::new(site.origin.file, lower);
            let Some(span) = sema::checked_span(&snap, site.origin, site.expr) else {
                continue;
            };
            out.push(EmitSource {
                dag: site.dag,
                path: self.file_path(site.origin.file),
                span,
            });
        }
        out
    }

    fn resolve_material_shaders(
        &mut self,
        metas: &[crate::hir_emit::MaterialShaderMeta],
    ) -> Vec<MaterialShaderRef> {
        let mut out = Vec::with_capacity(metas.len());
        for meta in metas {
            let mut sites = BTreeSet::new();
            for &(origin, attach_id) in &meta.sites {
                let Ok(lower) = self.lower(origin.file) else {
                    continue;
                };
                let snap = hir::ModuleSnapshot::new(origin.file, lower);
                if let Some(span) = sema::checked_span(&snap, origin, attach_id) {
                    sites.insert(MaterialShaderSite {
                        path: self.file_path(origin.file),
                        span,
                    });
                }
            }
            out.push(MaterialShaderRef {
                name: meta.name.clone(),
                param_schema_hash: meta.param_schema_hash,
                byte_size: meta.byte_size,
                params: meta.params.clone(),
                sites,
            });
        }
        out
    }
}

fn emission_file_closure(inputs: &Inputs, pkg: PackageId) -> BTreeSet<FileId> {
    let mut reached = BTreeSet::new();
    let Some(spec) = inputs.specs.get(&pkg) else {
        return reached;
    };
    let target_pkg = spec.mod_target;
    let mut pending: Vec<FileId> = spec
        .entry
        .into_iter()
        .chain(spec.exports.values().copied())
        .collect();
    while let Some(file) = pending.pop() {
        let Some(scope) = inputs.scopes.get(&file) else {
            continue;
        };
        if Some(scope.package) != target_pkg && reached.insert(file) {
            pending.extend(scope.direct_imports.values().copied());
        }
    }
    reached
}

fn compute_partial_host_libraries(
    inputs: &Inputs,
    root: PackageId,
    emitted: &BTreeSet<FileId>,
) -> BTreeSet<PackageId> {
    let mut partial = BTreeSet::new();
    let Some(target) = inputs.specs.get(&root).and_then(|s| s.mod_target) else {
        return partial;
    };
    let host_closure = emission_file_closure(inputs, target);
    let host_libraries: BTreeSet<PackageId> = host_closure
        .iter()
        .filter_map(|file| inputs.scopes.get(file).map(|s| s.package))
        .filter(|pkg| {
            inputs
                .specs
                .get(pkg)
                .is_some_and(|s| s.role == PackageRole::Library)
        })
        .collect();
    for &lib_pkg in &host_libraries {
        if let Some(lib_spec) = inputs.specs.get(&lib_pkg)
            && lib_spec.files.keys().any(|fid| !emitted.contains(fid))
        {
            partial.insert(lib_pkg);
        }
    }
    partial
}

fn check_library_resources(
    inputs: &Inputs,
    profile: &fret_loader::MountProfile,
) -> Option<BTreeMap<String, BTreeSet<String>>> {
    let mut asset_paths: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut seen_paths: BTreeSet<(PackageId, String, u8)> = BTreeSet::new();
    let mut seen_digests: BTreeSet<(u8, [u8; 16])> = BTreeSet::new();
    let mut font_bytes = 0u32;
    let mut texture_bytes = 0u32;

    let active_pkgs: BTreeSet<PackageId> =
        crate::collect_btree_set(inputs.scopes.values().map(|s| s.package));

    for pkg in active_pkgs {
        let Some(spec) = inputs.specs.get(&pkg) else {
            continue;
        };
        let Some(manifest) = spec.manifest.as_ref() else {
            continue;
        };
        let mut record_asset = |path: &str, kind: u8, face_index: Option<u32>| -> Option<()> {
            let bytes = spec.resources.get(path)?;
            if !seen_paths.insert((pkg, path.to_owned(), kind)) {
                if let Some(idx) = face_index {
                    crate::model::resources::font_metrics_at(bytes, idx)?;
                }
                return Some(());
            }
            let digest = crate::blake3_128(bytes);
            if seen_digests.insert((kind, digest)) {
                let decoded = match face_index {
                    Some(idx) if kind == 4 => {
                        crate::model::resources::font_asset_size_at(bytes, idx)?
                    }
                    _ => asset_size(path, kind, bytes, profile.max_texture_dimension)?,
                };
                if kind == 4 {
                    font_bytes = font_bytes.checked_add(decoded)?;
                } else {
                    texture_bytes = texture_bytes.checked_add(decoded)?;
                }
            } else if let Some(idx) = face_index {
                crate::model::resources::font_metrics_at(bytes, idx)?;
            }
            asset_paths
                .entry(spec.root.clone())
                .or_default()
                .insert(path.to_owned());
            Some(())
        };

        for path in spec.resources.keys() {
            if let Some(kind) = asset_kind(path)
                && !manifest
                    .font_families
                    .values()
                    .any(|f| f.contains_file(path))
                && !manifest.cursors.values().any(|c| c.file == *path)
            {
                record_asset(path, kind, None)?;
            }
        }
        for cursor in manifest.cursors.values() {
            record_asset(&cursor.file, 5, None)?;
        }
        for font in manifest.font_families.values() {
            for (file, face_index) in font.file_entries() {
                record_asset(file, 4, Some(face_index))?;
            }
        }
    }
    for (pkg, _, asset) in &inputs.extra_assets {
        if seen_digests.insert((asset.kind, asset.digest)) {
            let total = if asset.kind == 4 {
                &mut font_bytes
            } else {
                &mut texture_bytes
            };
            *total = total.checked_add(asset.decoded_bytes)?;
        }
        asset_paths
            .entry(inputs.specs.get(pkg)?.root.clone())
            .or_default()
            .insert(asset.path.clone());
    }
    Some(asset_paths)
}

// The public diagnostic points to the named argument, including its label.
fn payload_argument_span(inputs: &Inputs, diagnostic: &CompilerDiagnostic) -> Option<(u32, u32)> {
    let span = diagnostic.span?;
    for (&file, snap) in &inputs.snapshots {
        if inputs.paths.get(&file) != Some(&diagnostic.path) {
            continue;
        }
        for (item, header) in snap.items().items().iter() {
            let Some(body) = snap.hir().body(item) else {
                continue;
            };
            for (idx, arg) in body.args().iter().enumerate() {
                if let HirArg::Named(_, e) = *arg
                    && sema::checked_span(snap, OwnerId::new(file, header.key), e) == Some(span)
                {
                    let range = snap.source_map().argument(item, idx)?;
                    return Some((range.start, range.end));
                }
            }
        }
    }
    None
}

fn collect_package_usage(inputs: &Inputs) -> BTreeMap<PackageId, ManifestUsageReport> {
    let u = inputs.universe();
    let mut resolver = HirResolver::new(&u);
    let mut reports: BTreeMap<PackageId, ManifestUsageReport> = BTreeMap::new();

    // Check parameter defaults and transitively instantiated generic bodies in libraries.
    let mut instantiated_generics: BTreeSet<OwnerId> = BTreeSet::new();
    let mut worklist: Vec<OwnerId> = Vec::new();
    for (&file, snap) in &inputs.snapshots {
        for (item_id, header) in snap.items().items().iter() {
            if header.import.is_some() {
                continue;
            }
            let Some(body) = snap.hir().body(item_id) else {
                continue;
            };
            let is_generic = header.key.kind == crate::hir::ItemKind::Component
                && !sema::resolve::extract_type_params(body).is_empty();
            if !is_generic {
                worklist.push(OwnerId::new(file, header.key));
            }
        }
    }
    let mut visited_owners: BTreeSet<OwnerId> = crate::collect_btree_set(worklist.iter().copied());
    while let Some(owner) = worklist.pop() {
        let Some((_, _, body)) = u.body(owner) else {
            continue;
        };
        for (_, node) in body.nodes().iter() {
            let Some(tag) = sema::nominal_name(body, node.tag) else {
                continue;
            };
            let Some(sym) = u.resolve(owner.file, &tag) else {
                continue;
            };
            if sym.kind != crate::hir::ItemKind::Component {
                continue;
            }
            if let Some((_, _, callee_body)) = u.body(sym.owner)
                && !sema::resolve::extract_type_params(callee_body).is_empty()
            {
                instantiated_generics.insert(sym.owner);
                if visited_owners.insert(sym.owner) {
                    worklist.push(sym.owner);
                }
            }
        }
    }

    for (&pkg_id, spec) in &inputs.specs {
        let Some(manifest) = spec.manifest.as_ref() else {
            continue;
        };
        let mut usage = ManifestUsageReport::default();
        usage.used_dependencies.clone_from(&spec.used_dependencies);

        // 1. Mod target counts as used dependency when listed in [dependencies].
        if let Some(target) = &manifest.mod_target
            && manifest.dependencies.contains_key(&target.target)
        {
            usage.used_dependencies.insert(target.target.clone());
        }

        // 2. Declared canonical i18n keys.
        if let Some(i18n) = &manifest.i18n
            && let Some(bytes) = spec.resources.get(&i18n.canonical)
            && let Ok(text) = std::str::from_utf8(bytes)
        {
            let full_path = if spec.root.is_empty() {
                i18n.canonical.clone()
            } else {
                format!("{}/{}", spec.root, i18n.canonical)
            };
            if let Ok(parsed) = crate::model::i18n::parse_catalog(&full_path, text) {
                usage.declared_i18n_keys.extend(parsed.into_keys());
            }
        }

        // 3. Scan owned source files for imports, fonts, assets, and i18n keys.
        for &file in spec.files.keys() {
            let Some(snap) = inputs.snapshots.get(&file) else {
                continue;
            };
            for (_, import_path) in snap.items().imports() {
                if !import_path.starts_with("./")
                    && !import_path.starts_with("../")
                    && let Some(dep_name) = package_name_from_import(import_path)
                    && manifest.dependencies.contains_key(dep_name)
                {
                    usage.used_dependencies.insert(dep_name.to_owned());
                }
            }

            for (item_id, header) in snap.items().items().iter() {
                if header.import.is_some() {
                    continue;
                }
                let Some(body) = snap.hir().body(item_id) else {
                    continue;
                };
                let owner = OwnerId::new(file, header.key);
                let is_generic_lib_component = spec.role == PackageRole::Library
                    && header.key.kind == crate::hir::ItemKind::Component
                    && !sema::resolve::extract_type_params(body).is_empty()
                    && !instantiated_generics.contains(&owner);
                let empty_env = BTreeMap::new();

                let expr_ids: Vec<crate::hir::ExprId> = if is_generic_lib_component {
                    let mut ids = Vec::new();
                    for p in body.params().values() {
                        if let Some(default_expr) = p.default {
                            collect_expr_subtree(body, default_expr, &mut ids);
                        }
                    }
                    ids
                } else {
                    body.exprs().iter().map(|(id, _)| id).collect()
                };

                for expr_id in expr_ids {
                    let Some(expr) = body.exprs().get(expr_id) else {
                        continue;
                    };
                    match expr {
                        HirExpr::Call { callee, args } => {
                            let Some(name) = sema::body_path_string(body, *callee) else {
                                continue;
                            };
                            let Some(arg_slice) = args.get(body.args()) else {
                                continue;
                            };
                            let first_str = arg_slice.first().and_then(|arg| match *arg {
                                HirArg::Value(e) | HirArg::Named(_, e) => resolver
                                    .eval_const_expr(owner, body, e, &empty_env, None)
                                    .and_then(V::into_string),
                                _ => None,
                            });
                            let Some(raw) = first_str else {
                                continue;
                            };
                            match name.as_str() {
                                "t" => {
                                    if usage.declared_i18n_keys.contains(&raw) {
                                        usage.used_i18n_keys.insert(raw);
                                    }
                                }
                                "font" | "icon" | "image" | "cue" | "cursor" | "asset" => {
                                    record_asset_glob_usage(spec, manifest, &raw, &mut usage);
                                }
                                _ => {}
                            }
                        }
                        HirExpr::Record(args) => {
                            for &arg in args.get(body.args()).unwrap_or_default() {
                                if let HirArg::Named(k, e) = arg {
                                    let field = body.text(k).unwrap_or_default();
                                    if field == "src"
                                        && let Some(val) = resolver
                                            .eval_const_expr(owner, body, e, &empty_env, None)
                                            .and_then(V::into_string)
                                    {
                                        record_asset_glob_usage(spec, manifest, &val, &mut usage);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }

                if is_generic_lib_component {
                    continue;
                }

                for (_, node) in body.nodes().iter() {
                    let tag = sema::nominal_name(body, node.tag).unwrap_or_default();
                    if matches!(tag.as_str(), "icon" | "image")
                        && let Some(actuals) = sema::component::node_actuals_block(body, node)
                    {
                        for &stmt in body.block(actuals).unwrap_or_default() {
                            if let HirStmt::Attr(a) = stmt
                                && let Some(&HirAttr::Property(None, e)) = body.attrs().get(a)
                                && let Some(val) = resolver
                                    .eval_const_expr(owner, body, e, &empty_env, None)
                                    .and_then(V::into_string)
                            {
                                record_asset_glob_usage(spec, manifest, &val, &mut usage);
                            }
                        }
                    }
                }

                for &attr in body.attrs().values() {
                    if let HirAttr::Property(Some(k), e) = attr {
                        let prop = body.text(k).unwrap_or_default();
                        if prop == "font_family"
                            && !matches!(
                                body.exprs().get(sema::unwrap_group(body, e)),
                                Some(HirExpr::TokenRef(..))
                            )
                            && let Some(val) = resolver
                                .eval_const_expr(owner, body, e, &empty_env, None)
                                .and_then(V::into_string)
                        {
                            usage.used_font_families.insert(val);
                        } else if prop == "src"
                            && let Some(val) = resolver
                                .eval_const_expr(owner, body, e, &empty_env, None)
                                .and_then(V::into_string)
                        {
                            record_asset_glob_usage(spec, manifest, &val, &mut usage);
                        }
                    }
                }
            }

            // Also scan folded consts, tokens, and theme values for font families and asset paths.
            if let Some(table) = inputs.tables.get(&file) {
                for constant in table.consts.values() {
                    if let Some(val) = &constant.value {
                        collect_value_usage(
                            spec,
                            manifest,
                            Some(constant.ty_label.as_str()),
                            val,
                            &mut usage,
                        );
                    }
                }
                for schema in table.tokens.values() {
                    for slot in schema.slots.values() {
                        if let Some(val) = &slot.value {
                            collect_value_usage(
                                spec,
                                manifest,
                                Some(slot.ty_label.as_str()),
                                val,
                                &mut usage,
                            );
                        }
                    }
                }
                for theme in table.themes.values() {
                    for val in theme.values.values() {
                        collect_value_usage(spec, manifest, None, val, &mut usage);
                    }
                }
            }
        }

        reports.insert(pkg_id, usage);
    }
    reports
}

fn collect_expr_subtree(
    body: &crate::hir::BodyHir,
    root: crate::hir::ExprId,
    out: &mut Vec<crate::hir::ExprId>,
) {
    let mut stack = vec![root];
    let mut seen = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        out.push(id);
        let Some(expr) = body.exprs().get(id) else {
            continue;
        };
        let push_args = |args: crate::hir::Slice<HirArg>, stack: &mut Vec<crate::hir::ExprId>| {
            for &arg in args.get(body.args()).unwrap_or_default() {
                match arg {
                    HirArg::Value(e)
                    | HirArg::Named(_, e)
                    | HirArg::Spread(e)
                    | HirArg::Interpolate(e, _) => stack.push(e),
                    HirArg::Text(_) | HirArg::Escape(_) => {}
                }
            }
        };
        match *expr {
            HirExpr::Group(e) | HirExpr::Unary { expr: e, .. } | HirExpr::Field { base: e, .. } => {
                stack.push(e);
            }
            HirExpr::Binary { lhs, rhs, .. } => {
                stack.push(lhs);
                stack.push(rhs);
            }
            HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                stack.push(cond);
                stack.push(then_expr);
                stack.push(else_expr);
            }
            HirExpr::Call { callee, args } => {
                stack.push(callee);
                push_args(args, &mut stack);
            }
            HirExpr::Index { base, index, .. } => {
                stack.push(base);
                stack.push(index);
            }
            HirExpr::DotMember { args, .. }
            | HirExpr::List(args)
            | HirExpr::Record(args)
            | HirExpr::Tuple(args)
            | HirExpr::FmtString(args) => push_args(args, &mut stack),
            HirExpr::Match { input, arms } => {
                stack.push(input);
                for &stmt in body.block(arms).unwrap_or_default() {
                    if let HirStmt::ValueArm(arm_block) = stmt {
                        for &arm_stmt in body.block(arm_block).unwrap_or_default() {
                            if let HirStmt::Expr(e) = arm_stmt {
                                stack.push(e);
                            }
                        }
                    }
                }
            }
            HirExpr::Block(block) => {
                for &stmt in body.block(block).unwrap_or_default() {
                    if let HirStmt::Expr(e) = stmt {
                        stack.push(e);
                    }
                }
            }
            HirExpr::Lambda { body: e, .. } => stack.push(e),
            HirExpr::Literal(_)
            | HirExpr::Ident(_)
            | HirExpr::Path(_)
            | HirExpr::Specialized(_)
            | HirExpr::TokenRef(..)
            | HirExpr::HandleRef(_)
            | HirExpr::Error => {}
        }
    }
}

fn collect_value_usage(
    spec: &PackageSpec,
    manifest: &crate::PackageManifest,
    ty_label: Option<&str>,
    val: &V,
    usage: &mut ManifestUsageReport,
) {
    match val {
        V::String(s) => {
            if ty_label.is_some_and(|t| t.starts_with("AssetRef<")) {
                record_asset_glob_usage(spec, manifest, s, usage);
            }
        }
        V::Record(fields) => {
            if ty_label == Some("TextStyle")
                && let Some(V::String(family)) = fields.get("font_family")
            {
                usage.used_font_families.insert(family.clone());
            }
            for v in fields.values() {
                collect_value_usage(spec, manifest, None, v, usage);
            }
        }
        _ => {}
    }
}

fn record_asset_glob_usage(
    spec: &PackageSpec,
    manifest: &crate::PackageManifest,
    raw: &str,
    usage: &mut ManifestUsageReport,
) {
    if manifest.asset_includes.is_empty() {
        return;
    }
    let normalized = raw.trim_start_matches("./");
    let resolved = if spec.resources.contains_key(normalized) {
        normalized.to_owned()
    } else if let Some(found) = spec.resources.keys().find(|path| {
        let stripped = path.strip_prefix("assets/").unwrap_or(path);
        stripped == normalized
            || stripped
                .rsplit_once('.')
                .is_some_and(|(stem, ext)| stem == normalized && !ext.contains('/'))
    }) {
        found.clone()
    } else {
        normalized.to_owned()
    };
    for glob in &manifest.asset_includes {
        if asset_glob_matches(glob, &resolved) {
            usage.used_asset_globs.insert(glob.clone());
        }
    }
}

fn package_name_from_import(spec: &str) -> Option<&str> {
    if spec.starts_with('@') {
        let mut parts = spec.splitn(3, '/');
        let scope = parts.next()?;
        let pkg = parts.next()?;
        if scope.len() <= 1 || pkg.is_empty() {
            return None;
        }
        let len = scope.len() + 1 + pkg.len();
        spec.get(..len)
    } else {
        let pkg = spec.split('/').next()?;
        (!pkg.is_empty()).then_some(pkg)
    }
}
