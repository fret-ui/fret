//! The build graph shares position-independent dependencies. Only reports read locations.
use super::*;
use crate::{
    Severity,
    hir::{Control, HirAttr, HirExpr, HirStmt, ItemKind, Literal, ModuleSnapshot, OwnerId},
    hir_lint::LintReport,
    sema::{self, SemaUniverse, lut::ThemeSkinLut},
};

#[derive(Default)]
pub(crate) struct Inputs {
    pub catalogs: Option<LoadedCatalogs>,
    pub host_tags: Arc<[String]>,
    // Source-only assets and host extents have no PackageSpec revision. Keep them
    // request-local, and never memoize a product that depends on these inputs.
    pub asset_paths: BTreeMap<(PackageId, String, u8), String>,
    pub extra_assets: Vec<(PackageId, String, crate::model::resources::Asset)>,
    pub specs: BTreeMap<PackageId, PackageSpec>,
    pub libraries: BTreeMap<PackageId, Arc<CompiledLibrary>>,
    pub snapshots: BTreeMap<FileId, ModuleSnapshot>,
    pub scopes: BTreeMap<FileId, Arc<ModuleScope>>,
    pub tables: BTreeMap<FileId, Arc<ModuleItemTable>>,
    pub typed: BTreeMap<OwnerId, Arc<crate::sema::expr::TypedBody>>,
    pub paths: BTreeMap<FileId, String>,
    pub mount_profile: fret_loader::MountProfile,
    pub(crate) summaries: BTreeMap<OwnerId, Arc<sema::ComponentSummary>>,
    pub(crate) contracts: BTreeMap<OwnerId, Arc<ComponentContract>>,
    pub(crate) skins: BTreeMap<OwnerId, crate::sema::SkinSummary>,
    lut_edges: Vec<MemoKey>,
    pub(crate) dependency_lint_owners: BTreeSet<OwnerId>,
    lint_edges: Vec<MemoKey>,
    rom_edges: Vec<MemoKey>,
    // IDs are session-local lookup keys. Observable traversal always follows
    // the current root, then dependency roots and reachable modules by path.
    pub(crate) package_order: Vec<PackageId>,
    pub(crate) module_order: Vec<FileId>,
    pub(crate) module_rank: BTreeMap<FileId, usize>,
    pub(super) reachable_dep_files: Vec<FileId>,
}

/// Both dependency libraries and the typed bodies of every reachable import
/// have been populated. Only prepare_rom can construct this view.
pub(super) struct RomInputs<'a> {
    root: PackageId,
    inputs: &'a mut Inputs,
}

impl RomInputs<'_> {
    pub(super) fn inputs(&mut self) -> &mut Inputs {
        self.inputs
    }
}

impl Inputs {
    pub(crate) fn ordered_specs(&self) -> impl Iterator<Item = (PackageId, &PackageSpec)> {
        self.package_order.iter().map(|&id| (id, &self.specs[&id]))
    }

    pub fn universe(&self) -> SemaUniverse<'_> {
        SemaUniverse {
            catalogs: self.catalogs.as_ref(),
            function_reads: Default::default(),
            snapshots: &self.snapshots,
            scopes: &self.scopes,
            paths: &self.paths,
            component_contracts: &self.contracts,
            skins: &self.skins,
        }
    }
}

pub(crate) fn collect_binding_owners(
    binding: &crate::sema::ResolvedBinding,
    out: &mut Vec<OwnerId>,
) {
    // Namespace aliases form a DAG. Visit each shared surface once, independent of how
    // many re-export paths reach it. The traversal order stays in declaration-name order.
    let mut seen = BTreeSet::new();
    let mut pending = vec![binding];
    while let Some(binding) = pending.pop() {
        match binding {
            crate::sema::ResolvedBinding::Symbol(sym) => out.push(sym.owner),
            crate::sema::ResolvedBinding::Namespace(ns) => {
                if seen.insert(Arc::as_ptr(ns)) {
                    pending.extend(ns.members.values().rev());
                }
            }
        }
    }
}

impl QueryDb {
    #[cfg(test)]
    pub(crate) fn test_inputs(&mut self, root: PackageId) -> Result<Inputs, QueryError> {
        self.request(|db| db.build_inputs(root))
    }

    pub(super) fn build_inputs(&mut self, root: PackageId) -> Result<Inputs, QueryError> {
        let ctx = self.catalog_ctx_for_root(root);
        let mut data = Inputs {
            catalogs: self.catalogs(root).cloned(),
            host_tags: self.host_tags.0.clone(),
            mount_profile: self.mount_profile(),
            ..Inputs::default()
        };

        // 1. Discover package specs reachable from `root`.
        data.package_order = self.package_order(root)?;
        for &pkg in &data.package_order {
            data.specs.insert(pkg, self.packages[&pkg].0.clone());
        }

        // 2. Discover only files reachable from `root` via direct imports (plus Mod target facades).
        let root_spec = data
            .specs
            .get(&root)
            .ok_or(QueryError::MissingPackage(root))?
            .clone();
        let mut reachable_files = BTreeSet::new();
        let mut file_queue: Vec<FileId> = root_spec.files.keys().copied().collect();
        if let Some(target_pkg) = root_spec.mod_target
            && let Some(target_spec) = data.specs.get(&target_pkg)
        {
            file_queue.extend(target_spec.entry);
            file_queue.extend(target_spec.exports.values().copied());
        }
        while let Some(file) = file_queue.pop() {
            if !reachable_files.insert(file) {
                continue;
            }
            let status = self.snapshot(file)?.status();
            if status != FrontendStatus::Valid {
                return Err(QueryError::Frontend(file, status));
            }
            let scope = self.module_scope_inner(file)?;
            file_queue.extend(scope.direct_imports.values().copied());
            data.scopes.insert(file, scope);
        }

        // 3. Load root package library and root files with full root-level edges.
        let root_lib = self.compiled_library_inner(root, ctx)?;
        for (&id, c) in &root_lib.components {
            data.contracts.insert(id, Arc::new(c.contract.clone()));
        }
        data.libraries.insert(root, root_lib);
        for target in [
            &mut data.lut_edges,
            &mut data.lint_edges,
            &mut data.rom_edges,
        ] {
            target.push(MemoKey::Package(Q::Package, root));
        }
        data.lint_edges
            .push(MemoKey::PackageInCtx(Q::CompiledLibrary, root, ctx));
        data.rom_edges
            .push(MemoKey::PackageInCtx(Q::CompiledLibrary, root, ctx));
        data.rom_edges.push(MemoKey::Global(Q::MountProfile));
        for key in [Q::ControlCatalog, Q::HostTags] {
            data.lint_edges.push(MemoKey::Global(key));
            data.rom_edges.push(MemoKey::Global(key));
        }

        data.paths = reachable_files
            .into_iter()
            .map(|file| (file, self.file_path(file)))
            .collect();
        data.module_order = data.paths.keys().copied().collect();
        data.module_order
            .sort_unstable_by_key(|file| &data.paths[file]);
        for (rank, &file) in data.module_order.iter().enumerate() {
            data.module_rank.insert(file, rank);
            self.items(file)?;
            self.bodies(file)?;
            data.snapshots
                .insert(file, ModuleSnapshot::new(file, self.lower(file)?));
            let table = self.module_item_table_inner(file)?;
            data.skins.extend(table.skins.clone());
            data.tables.insert(file, table);

            let pkg = data.scopes[&file].package;
            if pkg == root {
                data.typed
                    .extend(self.module_semantics_inner(file, ctx)?.bodies.clone());
                for k in [
                    Q::FilePath,
                    Q::ItemTree,
                    Q::Hir,
                    Q::ModuleScope,
                    Q::ModuleItemTable,
                ] {
                    data.lut_edges.push(MemoKey::File(k, file));
                    data.lint_edges.push(MemoKey::File(k, file));
                    data.rom_edges.push(MemoKey::File(k, file));
                }
                let sema_key = MemoKey::FileInCtx(Q::ModuleSemantics, file, ctx);
                data.lut_edges.push(sema_key);
                data.lint_edges.push(sema_key);
                data.rom_edges.push(sema_key);
            } else {
                // Scoped dependency file edges: exclude Q::Hir, Q::ModuleSemantics, and
                // Q::CompiledLibrary so private/unimported body edits cut off early!
                let _ = self.interface_hash_inner(file)?;
                data.reachable_dep_files.push(file);
                for target in [
                    &mut data.lut_edges,
                    &mut data.lint_edges,
                    &mut data.rom_edges,
                ] {
                    target.push(MemoKey::Package(Q::Package, pkg));
                    for k in [
                        Q::FilePath,
                        Q::ItemTree,
                        Q::InterfaceHash,
                        Q::ModuleScope,
                        Q::ModuleItemTable,
                    ] {
                        target.push(MemoKey::File(k, file));
                    }
                }
            }
        }

        // 4. Discover reachable dependency items and attach per-item edges ONLY for used items.
        let mut visited_items = BTreeSet::new();
        let mut item_queue: Vec<OwnerId> = Vec::new();
        for &file in root_spec.files.keys() {
            if let Some(snap) = data.snapshots.get(&file) {
                for (_, h) in snap.items().items().iter() {
                    if h.import.is_none() {
                        item_queue.push(OwnerId::new(file, h.key));
                    }
                }
            }
            if let Some(scope) = data.scopes.get(&file) {
                for binding in scope.public_surface.values() {
                    collect_binding_owners(binding, &mut item_queue);
                }
            }
        }
        if root_spec.role == PackageRole::App {
            // App bundles emit module-level contexts/states/computed/keymaps from imported files.
            for &file in &data.reachable_dep_files {
                if let Some(snap) = data.snapshots.get(&file) {
                    for (id, h) in snap.items().items().iter() {
                        if matches!(
                            h.key.kind,
                            ItemKind::Context
                                | ItemKind::State
                                | ItemKind::Computed
                                | ItemKind::Keymap
                        ) && (h.key.kind == ItemKind::Keymap
                            || snap.hir().body(id).is_some_and(|b| {
                                b.block(b.root().fields)
                                    .unwrap_or_default()
                                    .iter()
                                    .any(|s| matches!(s, HirStmt::Expr(_)))
                            }))
                        {
                            item_queue.push(OwnerId::new(file, h.key));
                        }
                        if let Some(body) = snap.hir().body(id)
                            && let Some(scope) = data.scopes.get(&file)
                        {
                            for name in sema::lut::row_template_names(body) {
                                if let Some(sym) = scope.resolve(&name)
                                    && sym.kind == ItemKind::Component
                                {
                                    item_queue.push(sym.owner);
                                }
                            }
                        }
                    }
                }
            }
        } else if root_spec.role == PackageRole::Mod
            && let Some(target_pkg) = root_spec.mod_target
            && let Some(target_spec) = data.specs.get(&target_pkg).cloned()
        {
            // Mod overrides inspect target component contracts (part caps & names), never bodies.
            let target_files: BTreeSet<FileId> = target_spec
                .entry
                .into_iter()
                .chain(target_spec.exports.values().copied())
                .collect();
            for file in target_files {
                if let Some(scope) = data.scopes.get(&file) {
                    for binding in scope.public_surface.values() {
                        let mut targets = Vec::new();
                        collect_binding_owners(binding, &mut targets);
                        for owner in targets {
                            if owner.local.kind == ItemKind::Component
                                && !data.contracts.contains_key(&owner)
                            {
                                let key = MemoKey::ItemInCtx(Q::ComponentContract, owner, ctx);
                                data.lut_edges.push(key);
                                let cc = self.component_contract_inner(owner, ctx)?;
                                data.contracts.insert(owner, cc);
                                data.rom_edges.push(key);
                            }
                        }
                    }
                }
                if let Some(snap) = data.snapshots.get(&file) {
                    for (_, h) in snap.items().items().iter() {
                        if h.key.kind == ItemKind::Component {
                            let owner = OwnerId::new(file, h.key);
                            if let std::collections::btree_map::Entry::Vacant(e) =
                                data.contracts.entry(owner)
                            {
                                let key = MemoKey::ItemInCtx(Q::ComponentContract, owner, ctx);
                                data.lut_edges.push(key);
                                let cc = self.component_contract_inner(owner, ctx)?;
                                e.insert(cc);
                                data.rom_edges.push(key);
                            }
                        }
                    }
                }
            }
        }

        while let Some(owner) = item_queue.pop() {
            if !visited_items.insert(owner) {
                continue;
            }
            let Some(scope) = data.scopes.get(&owner.file) else {
                continue;
            };
            let is_dep = scope.package != root;
            if is_dep {
                // Lint only reachable library bodies. Unused private edits must still cut off.
                if data
                    .specs
                    .get(&scope.package)
                    .is_some_and(|dep| dep.role == PackageRole::Library)
                    && !(root_spec.role == PackageRole::Mod
                        && owner.local.kind == ItemKind::Component)
                    && matches!(
                        owner.local.kind,
                        ItemKind::Component
                            | ItemKind::Skin
                            | ItemKind::Keyframes
                            | ItemKind::Const
                            | ItemKind::Fn
                            | ItemKind::State
                            | ItemKind::Computed
                    )
                {
                    data.dependency_lint_owners.insert(owner);
                    data.lint_edges.push(MemoKey::Item(Q::ItemBody, owner));
                }
                match owner.local.kind {
                    ItemKind::Component => {
                        let cc = self.component_contract_inner(owner, ctx)?;
                        let callees: Vec<OwnerId> = cc.callees.iter().copied().collect();
                        data.contracts.insert(owner, cc);
                        for target in [
                            &mut data.lut_edges,
                            &mut data.lint_edges,
                            &mut data.rom_edges,
                        ] {
                            target.push(MemoKey::ItemInCtx(Q::ComponentContract, owner, ctx));
                        }
                        if root_spec.role != PackageRole::Mod {
                            let _ = self.item_body_inner(owner)?;
                            let _ = self.component_summary_inner(owner, ctx)?;
                            data.lut_edges.push(MemoKey::Item(Q::ItemBody, owner));
                            data.rom_edges.push(MemoKey::Item(Q::ItemBody, owner));
                            data.rom_edges.push(MemoKey::ItemInCtx(
                                Q::ComponentSummary,
                                owner,
                                ctx,
                            ));
                        }
                        item_queue.extend(callees);
                    }
                    ItemKind::Skin => {
                        let _ = self.item_body_inner(owner)?;
                        for target in [
                            &mut data.lut_edges,
                            &mut data.lint_edges,
                            &mut data.rom_edges,
                        ] {
                            target.push(MemoKey::Item(Q::ItemBody, owner));
                        }
                    }
                    ItemKind::Keyframes
                    | ItemKind::Const
                    | ItemKind::PureAlias
                    | ItemKind::Fn
                    | ItemKind::Context
                    | ItemKind::State
                    | ItemKind::Computed
                    | ItemKind::Keymap => {
                        let _ = self.item_body_inner(owner)?;
                        if matches!(
                            owner.local.kind,
                            ItemKind::Const | ItemKind::PureAlias | ItemKind::Fn
                        ) {
                            data.lut_edges.push(MemoKey::Item(Q::ItemBody, owner));
                        }
                        data.rom_edges.push(MemoKey::Item(Q::ItemBody, owner));
                    }
                    _ => {}
                }
            } else if owner.local.kind == ItemKind::Component
                && let Some(cc) = data.contracts.get(&owner)
            {
                item_queue.extend(cc.callees.iter().copied());
            }

            if owner.local.kind == ItemKind::Component
                && data
                    .contracts
                    .get(&owner)
                    .is_some_and(|c| !c.slots.is_empty())
                && root_spec.role != PackageRole::Mod
            {
                data.summaries
                    .insert(owner, self.component_summary_inner(owner, ctx)?);
                data.lint_edges
                    .push(MemoKey::ItemInCtx(Q::ComponentSummary, owner, ctx));
            }
            if is_dep
                && owner.local.kind == ItemKind::Component
                && root_spec.role == PackageRole::Mod
            {
                continue;
            }
            let Some(snap) = data.snapshots.get(&owner.file) else {
                continue;
            };
            let Some(item_id) = snap.item_id(owner.local) else {
                continue;
            };
            let Some(body) = snap.hir().body(item_id) else {
                continue;
            };
            let scope = data.scopes[&owner.file].clone();
            for (expr, _) in body.exprs().iter() {
                if let Some(name) = sema::body_path_string(body, expr)
                    && let Some(sym) = scope.resolve(&name)
                    && matches!(
                        sym.kind,
                        ItemKind::Skin
                            | ItemKind::Component
                            | ItemKind::Keyframes
                            | ItemKind::Const
                            | ItemKind::PureAlias
                            | ItemKind::Fn
                    )
                    && !visited_items.contains(&sym.owner)
                {
                    item_queue.push(sym.owner);
                }
            }
            for stmt in body.stmts() {
                if let HirStmt::Control(Control::Spread(_), block) = *stmt
                    && let Some(name) = body.block(block).and_then(|stmts| {
                        stmts.iter().find_map(|s| match *s {
                            HirStmt::Label(k) | HirStmt::Binder(k) => {
                                body.text(k).map(str::to_owned)
                            }
                            HirStmt::Expr(e) => sema::body_path_string(body, e),
                            _ => None,
                        })
                    })
                    && let Some(sym) = scope.resolve(&name)
                    && !visited_items.contains(&sym.owner)
                {
                    item_queue.push(sym.owner);
                }
            }
            for &attr in body.attrs().values() {
                if let HirAttr::Property(Some(k), e) = attr
                    && body.text(k) == Some("row_template")
                    && let Some(&HirExpr::Literal(Literal::Str(s) | Literal::RawStr(s))) =
                        body.exprs().get(sema::unwrap_group(body, e))
                    && let Some(name) = body.text(s).and_then(sema::decode_literal_string)
                    && let Some(sym) = scope.resolve(&name)
                    && sym.kind == ItemKind::Component
                    && !visited_items.contains(&sym.owner)
                {
                    item_queue.push(sym.owner);
                }
            }
        }

        // Lints on dependency bodies need the same type facts as local lints (e.g. List<Color>
        // is a positional projection). Keep invalidation scoped to the owners visited above.
        for file in data
            .dependency_lint_owners
            .iter()
            .map(|o| o.file)
            .collect::<BTreeSet<_>>()
        {
            let module = self.module_semantics_inner(file, ctx)?;
            data.typed.extend(
                module
                    .bodies
                    .iter()
                    .filter(|(id, _)| data.dependency_lint_owners.contains(id))
                    .map(|(&id, body)| (id, Arc::clone(body))),
            );
        }
        // Files and reachable owners can contribute the same edge. Canonicalize
        // once, avoiding a linear membership scan for every edge in a large catalog.
        for edges in [
            &mut data.lut_edges,
            &mut data.lint_edges,
            &mut data.rom_edges,
        ] {
            edges.sort_unstable();
            edges.dedup();
        }
        Ok(data)
    }

    pub(super) fn prepare_rom<'a>(
        &mut self,
        root: PackageId,
        inputs: &'a mut Inputs,
    ) -> Result<RomInputs<'a>, QueryError> {
        let ctx = self.catalog_ctx_for_root(root);
        for &dep_pkg in &inputs.package_order[1..] {
            let lib = self.compiled_library_inner(dep_pkg, ctx)?;
            for (&id, c) in &lib.components {
                inputs
                    .contracts
                    .entry(id)
                    .or_insert_with(|| Arc::new(c.contract.clone()));
            }
            inputs.libraries.insert(dep_pkg, lib);
        }
        for &file in &inputs.reachable_dep_files {
            inputs
                .typed
                .extend(self.module_semantics_inner(file, ctx)?.bodies.clone());
        }
        Ok(RomInputs { root, inputs })
    }

    pub(super) fn specialize(
        &mut self,
        pkg: PackageId,
        inputs: &Inputs,
    ) -> Result<Arc<ThemeSkinLut<u32>>, QueryError> {
        let key = MemoKey::Package(Q::ThemeSkinLut, pkg);
        let v = self.stage(key, &inputs.lut_edges, |_| {
            Ok(Value::Lut(Arc::new(crate::sema::lut::specialize(
                pkg, inputs,
            )?)))
        })?;
        Ok(extract!(v, Lut))
    }

    /// Evaluate the finite skin state space for every reachable theme.
    pub fn theme_skin_lut(&mut self, pkg: PackageId) -> Result<Arc<ThemeSkinLut<u32>>, QueryError> {
        self.request(|db| {
            if let Some(v) = db.current(MemoKey::Package(Q::ThemeSkinLut, pkg)) {
                return Ok(extract!(v, Lut));
            }
            let inputs = db.build_inputs(pkg)?;
            db.specialize(pkg, &inputs)
        })
    }

    pub(super) fn lint_package_inner(
        &mut self,
        pkg: PackageId,
        inputs: &Inputs,
        lut: &ThemeSkinLut<u32>,
    ) -> Result<Arc<LintReport>, QueryError> {
        let key = MemoKey::Package(Q::LintPackage, pkg);
        if let Some(v) = self.current(key) {
            return Ok(extract!(v, Report));
        }
        let mut edges = inputs.lint_edges.clone();
        edges.push(MemoKey::Package(Q::ThemeSkinLut, pkg));
        let v = self.stage(key, &edges, |_| {
            let mut report = crate::hir_lint::check(pkg, inputs, lut);
            // The wrapper itself may be empty while its trigger supplies the
            // accessible name. Check the exact reported node and its parts.
            report.diagnostics.retain(|d| {
                d.code != "icon_only_control_missing_a11y_label" || !labelled_trigger(inputs, d)
            });
            Ok(Value::Report(Arc::new(report)))
        })?;
        Ok(extract!(v, Report))
    }

    /// Check the package after specialization, retaining unresolved proof obligations.
    pub fn lint_package(&mut self, pkg: PackageId) -> Result<Arc<LintReport>, QueryError> {
        self.request(|db| {
            let key = MemoKey::Package(Q::LintPackage, pkg);
            if let Some(v) = db.current(key) {
                return Ok(extract!(v, Report));
            }
            let inputs = db.build_inputs(pkg)?;
            let lut = db.specialize(pkg, &inputs)?;
            db.lint_package_inner(pkg, &inputs, &lut)
        })
    }

    /// Encode the current App or Mod into an unsigned v1 bundle.
    pub fn emit_package_rom(&mut self, pkg: PackageId) -> Result<Arc<[u8]>, QueryError> {
        self.request(|db| Ok(db.rom(pkg)?.bytes.clone()))
    }

    pub(super) fn rom(
        &mut self,
        pkg: PackageId,
    ) -> Result<Arc<crate::hir_emit::Product>, QueryError> {
        let ctx = self.catalog_ctx_for_root(pkg);
        let key = MemoKey::Package(Q::EmitPackageRom, pkg);
        if let Some(v) = self.current(key) {
            return Ok(extract!(v, Product));
        }
        let mut inputs = self.build_inputs(pkg)?;
        let errors: Vec<_> = sema::tags::unresolved(&inputs)
            .into_iter()
            .map(|(_, _, e)| e)
            .collect();
        if !errors.is_empty() {
            return Err(QueryError::PackageLoad(errors));
        }
        let lut = self.specialize(pkg, &inputs)?;
        let report = self.lint_package_inner(pkg, &inputs, &lut)?;

        // Fail closed on Severity::Error across lint_package(pkg) and all reachable libraries.
        let mut errors: Vec<CompilerDiagnostic> = report
            .diagnostics()
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .cloned()
            .collect();
        for &dep_pkg in &inputs.package_order[1..] {
            let dep_errors = self.package_errors_inner(dep_pkg, ctx)?;
            errors.extend(dep_errors.iter().cloned());
        }
        if !errors.is_empty() {
            crate::sema::sort_dedup_diagnostics(&mut errors);
            return Err(QueryError::PackageLoad(errors));
        }

        let prepared = self.prepare_rom(pkg, &mut inputs)?;
        self.rom_from_inputs(prepared, &lut)
    }

    /// Both callers have checked the lint report and each dependency's error
    /// projection. Reuse that exact graph instead of assembling it a second time.
    pub(super) fn rom_from_inputs(
        &mut self,
        prepared: RomInputs<'_>,
        lut: &ThemeSkinLut<u32>,
    ) -> Result<Arc<crate::hir_emit::Product>, QueryError> {
        let RomInputs { root: pkg, inputs } = prepared;
        let key = MemoKey::Package(Q::EmitPackageRom, pkg);
        let ctx = self.catalog_ctx_for_root(pkg);
        for &dep_pkg in &inputs.package_order[1..] {
            inputs
                .rom_edges
                .push(MemoKey::PackageInCtx(Q::PackageErrors, dep_pkg, ctx));
        }
        inputs
            .rom_edges
            .push(MemoKey::Package(Q::ThemeSkinLut, pkg));
        inputs.rom_edges.push(MemoKey::Package(Q::LintPackage, pkg));

        let mut precomputed = None;
        if self.needs_compute(key, &inputs.rom_edges)? {
            precomputed = Some(Arc::new(crate::hir_emit::encode(
                pkg,
                inputs,
                &lut.freeze_a(inputs)?,
            )?));
        }
        let v = self.stage(key, &inputs.rom_edges, |_| {
            Ok(Value::Product(
                precomputed.take().ok_or(QueryError::InconsistentValue)?,
            ))
        })?;
        Ok(extract!(v, Product))
    }

    /// Pack a Mod bundle into a canonical v1 archive.
    pub fn emit_project_archive(&mut self, pkg: PackageId) -> Result<Arc<[u8]>, QueryError> {
        self.request(|db| {
            let key = MemoKey::Package(Q::EmitProjectArchive, pkg);
            if let Some(v) = db.current(key) {
                return Ok(extract!(v, Binary));
            }
            let product = db.rom(pkg)?;
            let profile = db.mount_profile();
            let pack_mod = db.pack_mod();
            if !pack_mod {
                return Err(QueryError::PackageLoad(vec![CompilerDiagnostic::error(
                    "E601",
                    "fret.toml",
                    None,
                    "Mod archive packing is disabled by CompileOptions",
                )]));
            }
            let v = db.stage(
                key,
                &[
                    MemoKey::Package(Q::EmitPackageRom, pkg),
                    MemoKey::Global(Q::MountProfile),
                    MemoKey::Global(Q::PackMod),
                ],
                |_| {
                    let archive = crate::emit::container::archive(
                        &product.bytes,
                        product.assets.iter().cloned(),
                        &profile,
                    )
                    .map_err(crate::hir_emit::error)?;
                    Ok(Value::Binary(archive.into()))
                },
            )?;
            Ok(extract!(v, Binary))
        })
    }
}

fn labelled_trigger(inputs: &Inputs, diagnostic: &crate::CompilerDiagnostic) -> bool {
    let Some(span) = diagnostic.span else {
        return false;
    };
    for (&file, snapshot) in &inputs.snapshots {
        if inputs.paths.get(&file) != Some(&diagnostic.path) {
            continue;
        }
        for (item, header) in snapshot.items().items().iter() {
            if header.key.kind != ItemKind::Component {
                continue;
            }
            let Some(body) = snapshot.hir().body(item) else {
                continue;
            };
            let owner = OwnerId::new(file, header.key);
            let Some((_, node)) = body
                .nodes()
                .iter()
                .find(|(id, _)| sema::checked_span(snapshot, owner, *id) == Some(span))
            else {
                continue;
            };
            let Some(content) = sema::component::node_body_block(body, node) else {
                continue;
            };
            for &stmt in body.block(content).unwrap_or_default() {
                let HirStmt::Node(id) = stmt else { continue };
                let Some(child) = body.nodes().get(id) else {
                    continue;
                };
                let is_trigger = body
                    .block(child.children)
                    .unwrap_or_default()
                    .iter()
                    .any(|s| {
                        let HirStmt::Part(p) = *s else { return false };
                        body.parts().get(p).and_then(|part| body.text(part.name)) == Some("trigger")
                    });
                if !is_trigger {
                    continue;
                }
                for key in [
                    "label",
                    "a11y_label",
                    "aria_label",
                    "labelled_by",
                    "aria_labelled_by",
                    "aria_labelledby",
                ] {
                    let Some(e) = sema::component::node_prop_expr(body, child, key) else {
                        continue;
                    };
                    match body.exprs().get(sema::unwrap_group(body, e)) {
                        None | Some(HirExpr::Literal(Literal::Null)) => continue,
                        Some(HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k)))
                            if body
                                .text(*k)
                                .and_then(sema::decode_literal_string)
                                .is_none_or(|s| s.is_empty()) =>
                        {
                            continue;
                        }
                        _ => return true,
                    }
                }
            }
        }
    }
    false
}
