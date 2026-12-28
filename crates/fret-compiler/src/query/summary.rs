//! Demand-driven semantic, `ComponentContract`, and `ComponentSummary` DAG queries on [`QueryDb`].

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::{
    CatalogCtxId, FileId, LoadedCatalogs, MemoKey, QueryDb, QueryError, QueryKind as Q, Value,
    extract,
};
use crate::{
    CompilerDiagnostic,
    hir::{ItemKind, ModuleSnapshot, OwnerId, Visibility},
    sema::{
        ComponentContract, ComponentSummary, HirResolver, ModuleItemTable, ModuleScope,
        ModuleSemantics, SemaUniverse, SkinSummary,
        component::{analyze_component_dag, compute_component_summary, direct_component_callees},
        expr::{TypedBody, check_component_body, check_non_component_body},
        resolve::build_module_scope,
        sort_dedup_diagnostics,
    },
};

type UniverseFiles = (
    BTreeMap<FileId, ModuleSnapshot>,
    BTreeMap<FileId, Arc<ModuleScope>>,
    BTreeMap<FileId, String>,
    BTreeMap<OwnerId, SkinSummary>,
);

impl QueryDb {
    fn catalogs_for_file(&self, file: FileId, ctx: CatalogCtxId) -> Option<&LoadedCatalogs> {
        let package = self.package(file);
        if self.control_catalog.0.is_some() {
            return self.catalogs.get(&package).or_else(|| {
                self.catalogs
                    .values()
                    .find(|loaded| loaded.contains(package))
            });
        }
        let target_digest = self
            .catalog_ctx_digests
            .get(ctx.0 as usize)
            .copied()
            .flatten();
        if target_digest.is_none()
            && let Some(own) = self.catalogs.get(&package)
            && own.root_manifest_digest().is_none()
        {
            return Some(own);
        }
        self.catalogs.values().find(|loaded| {
            loaded.contains(package) && loaded.root_manifest_digest() == target_digest
        })
    }

    // Replay reads from the last successful evaluation before checking stamps.
    // A recomputation replaces this suffix, including when a call disappeared.
    fn previous_functions(
        &mut self,
        key: MemoKey,
        edges: &mut Vec<MemoKey>,
    ) -> Result<(), QueryError> {
        // Only replay dynamic reads if the fixed prefix still matches. The
        // suffix can name a module that is no longer part of this graph.
        let Some(memo) = self.memos.get(&key) else {
            return Ok(());
        };
        if memo.verified_at == self.revision
            || !memo.deps.starts_with(&self.resolve_dep_stamps(edges)?)
        {
            return Ok(());
        }
        let reads = memo
            .deps
            .iter()
            .skip(edges.len())
            .filter_map(|&(k, _)| match k {
                MemoKey::Item(Q::ItemBody, o) if o.local.kind == ItemKind::Fn => Some(o),
                _ => None,
            })
            .collect();
        let fixed = edges.len();
        if self.function_edges(edges, reads).is_err() {
            // Dropping the previous suffix forces evaluation against current imports.
            edges.truncate(fixed);
        }
        Ok(())
    }

    fn imported_tables(
        &mut self,
        root: FileId,
        edges: &mut Vec<MemoKey>,
    ) -> Result<(), QueryError> {
        let mut seen = BTreeSet::from([root]);
        let mut pending = vec![root];
        while let Some(file) = pending.pop() {
            // A verified parent may outlive its inputs after an LRU eviction.
            let (_, targets) = self.manifest_bindings(file)?;
            for &dep in targets.iter() {
                if seen.insert(dep) {
                    self.module_item_table_inner(dep)?;
                    edges.push(MemoKey::File(Q::ModuleItemTable, dep));
                    pending.push(dep);
                }
            }
        }
        Ok(())
    }

    fn function_edges(
        &mut self,
        edges: &mut Vec<MemoKey>,
        reads: BTreeSet<OwnerId>,
    ) -> Result<(), QueryError> {
        for owner in reads {
            let edge = MemoKey::Item(Q::ItemBody, owner);
            if edges.contains(&edge)
                || !self.sources.contains_key(&owner.file)
                || self.items(owner.file)?.item_id(owner.local).is_none()
            {
                continue;
            }
            self.item_body_inner(owner)?;
            edges.push(edge);
        }
        Ok(())
    }

    // A concrete instantiation checks the generic body and reads its direct
    // contracts. Only generic descendants continue the traversal.
    fn instantiation_edges(
        &mut self,
        contracts: &mut BTreeMap<OwnerId, Arc<ComponentContract>>,
        edges: &mut Vec<MemoKey>,
        ctx: CatalogCtxId,
    ) -> Result<(), QueryError> {
        let mut pending: Vec<_> = contracts.keys().copied().collect();
        while let Some(owner) = pending.pop() {
            let contract = &contracts[&owner];
            if contract.type_parameters.is_empty() {
                continue;
            }
            self.item_body_inner(owner)?;
            edges.push(MemoKey::Item(Q::ItemBody, owner));
            let children = contract.callees.clone();
            for child in children {
                if let std::collections::btree_map::Entry::Vacant(entry) = contracts.entry(child) {
                    let key = MemoKey::ItemInCtx(Q::ComponentContract, child, ctx);
                    let value = self.current(key).ok_or(QueryError::InconsistentValue)?;
                    entry.insert(extract!(value, CompContract));
                    edges.push(key);
                    pending.push(child);
                }
            }
        }
        Ok(())
    }

    /// Computes the content fingerprint of a single declaration `owner`, enabling
    /// item-level early cutoff when sibling declarations in the same file change.
    pub fn item_body_fingerprint(&mut self, owner: OwnerId) -> Result<u64, QueryError> {
        self.request(|db| db.item_body_inner(owner))
    }

    pub(super) fn item_body_inner(&mut self, owner: OwnerId) -> Result<u64, QueryError> {
        if let Some(v) = self.current(MemoKey::Item(Q::ItemBody, owner)) {
            return Ok(extract!(v, ItemBody));
        }
        let tree = self.items(owner.file)?;
        let hir = self.bodies(owner.file)?;
        let item_id = tree
            .items()
            .iter()
            .find_map(|(id, h)| (h.key == owner.local).then_some(id))
            .ok_or(QueryError::InconsistentValue)?;
        let fp = hir
            .body(item_id)
            .ok_or(QueryError::InconsistentValue)?
            .fingerprint();
        Ok(extract!(
            self.stage(
                MemoKey::Item(Q::ItemBody, owner),
                &[MemoKey::File(Q::Hir, owner.file)],
                |_| Ok(Value::ItemBody(fp))
            )?,
            ItemBody
        ))
    }

    /// Resolves the lexical, package-visible, and public binding scope for `file`.
    pub fn module_scope(&mut self, file: FileId) -> Result<Arc<ModuleScope>, QueryError> {
        self.request(|db| db.module_scope_inner(file))
    }

    pub(super) fn module_scope_inner(
        &mut self,
        root: FileId,
    ) -> Result<Arc<ModuleScope>, QueryError> {
        enum Task {
            Visit(FileId),
            Finish(FileId, Arc<crate::hir::ItemTree>, Arc<[FileId]>),
        }
        let mut done: BTreeMap<FileId, Arc<ModuleScope>> = BTreeMap::new();
        let mut cyclic = BTreeSet::new();
        let mut active: BTreeMap<FileId, usize> = BTreeMap::new();
        let mut path: Vec<(Q, FileId)> = Vec::new();
        let mut work = vec![Task::Visit(root)];

        while let Some(task) = work.pop() {
            match task {
                Task::Visit(f) => {
                    if done.contains_key(&f) {
                        continue;
                    }
                    if let Some(v) = self.current(MemoKey::File(Q::ModuleScope, f)) {
                        done.insert(f, extract!(v, ModuleScope));
                        continue;
                    }
                    if let Some(&start) = active.get(&f) {
                        // Recover the declaration surface at an import back edge so
                        // the function graph can still diagnose cross-file recursion.
                        let snapshot = ModuleSnapshot::new(f, self.lower(f)?);
                        if !snapshot
                            .items()
                            .items()
                            .iter()
                            .any(|(_, h)| h.key.kind == ItemKind::Fn)
                        {
                            path.push((Q::ModuleScope, f));
                            return Err(QueryError::Cycle(path[start..].to_vec()));
                        }
                        cyclic.extend(path[start..].iter().map(|&(_, file)| file));
                        let local = build_module_scope(
                            f,
                            self.package(f),
                            &self.file_path(f),
                            &snapshot,
                            &BTreeMap::new(),
                            &BTreeMap::new(),
                        );
                        done.insert(f, Arc::new(local));
                        continue;
                    }
                    active.insert(f, path.len());
                    path.push((Q::ModuleScope, f));
                    let tree = self.items(f)?;
                    let (_, targets) = self.manifest_bindings(f)?;
                    work.push(Task::Finish(f, tree, targets.clone()));
                    work.extend(targets.iter().rev().copied().map(Task::Visit));
                }
                Task::Finish(f, tree, targets) => {
                    active.remove(&f);
                    path.pop();
                    let mut edges =
                        vec![MemoKey::File(Q::ItemTree, f), MemoKey::File(Q::Manifest, f)];
                    // Include individual Bus item bodies so editing component bodies never
                    // invalidates ModuleScope.
                    for (_, header) in tree.items().iter() {
                        if header.key.kind == ItemKind::Bus {
                            let bus_owner = OwnerId::new(f, header.key);
                            let _ = self.item_body_inner(bus_owner)?;
                            edges.push(MemoKey::Item(Q::ItemBody, bus_owner));
                        }
                    }
                    for &dep in targets.iter() {
                        if active.contains_key(&dep) || dep == f {
                            edges.push(MemoKey::File(Q::ItemTree, dep));
                            edges.push(MemoKey::File(Q::Manifest, dep));
                        } else {
                            edges.push(MemoKey::File(Q::ModuleScope, dep));
                        }
                    }
                    if cyclic.contains(&f) {
                        // A recovered back edge depends on every member's import list.
                        for &member in &cyclic {
                            edges.push(MemoKey::File(Q::ItemTree, member));
                            edges.push(MemoKey::File(Q::Manifest, member));
                        }
                    }
                    let key = MemoKey::File(Q::ModuleScope, f);
                    let mut precomputed = None;
                    if self.needs_compute(key, &edges)? {
                        let snap = ModuleSnapshot::new(f, self.lower(f)?);
                        let mut direct_imports = BTreeMap::new();
                        for ((_, import_path), &dep) in tree.imports().zip(targets.iter()) {
                            direct_imports.insert(import_path.to_owned(), dep);
                        }
                        let mut upstream = BTreeMap::new();
                        for &dep in targets.iter() {
                            let scope = done.get(&dep).ok_or(QueryError::InconsistentValue)?;
                            upstream.insert(dep, scope.clone());
                        }
                        let pkg = self.package(f);
                        let path_label = self.file_path(f);
                        let mut scope = build_module_scope(
                            f,
                            pkg,
                            &path_label,
                            &snap,
                            &direct_imports,
                            &upstream,
                        );
                        if cyclic.contains(&f) {
                            scope.diagnostics.push(CompilerDiagnostic::error(
                                "E602",
                                path_label,
                                None,
                                "cyclic import",
                            ));
                        }
                        precomputed = Some(Arc::new(scope));
                    }
                    let scope = extract!(
                        self.stage(key, &edges, |_| {
                            Ok(Value::ModuleScope(
                                precomputed.take().ok_or(QueryError::InconsistentValue)?,
                            ))
                        })?,
                        ModuleScope
                    );
                    done.insert(f, scope);
                }
            }
        }
        done.remove(&root).ok_or(QueryError::InconsistentValue)
    }

    /// Resolves non-component declaration signatures, tokens, themes, skins, and constants for `file`.
    pub fn module_item_table(&mut self, file: FileId) -> Result<Arc<ModuleItemTable>, QueryError> {
        self.request(|db| db.module_item_table_inner(file))
    }

    pub(super) fn module_item_table_inner(
        &mut self,
        root: FileId,
    ) -> Result<Arc<ModuleItemTable>, QueryError> {
        enum Task {
            Visit(FileId),
            Finish(FileId, Arc<crate::hir::ItemTree>, Arc<[FileId]>),
        }
        let mut done: BTreeMap<FileId, Arc<ModuleItemTable>> = BTreeMap::new();
        let mut active = BTreeSet::new();
        let mut work = vec![Task::Visit(root)];

        while let Some(task) = work.pop() {
            match task {
                Task::Visit(f) => {
                    if done.contains_key(&f) {
                        continue;
                    }
                    if let Some(v) = self.current(MemoKey::File(Q::ModuleItemTable, f)) {
                        done.insert(f, extract!(v, ModuleItemTable));
                        continue;
                    }
                    if !active.insert(f) {
                        continue;
                    }
                    let tree = self.items(f)?;
                    let _ = self.module_scope_inner(f)?;
                    let (_, targets) = self.manifest_bindings(f)?;
                    work.push(Task::Finish(f, tree, targets.clone()));
                    work.extend(targets.iter().rev().copied().map(Task::Visit));
                }
                Task::Finish(f, tree, targets) => {
                    active.remove(&f);
                    let mut edges = vec![
                        MemoKey::File(Q::ItemTree, f),
                        MemoKey::File(Q::ModuleScope, f),
                    ];
                    // Depend ONLY on non-component item bodies so component body edits
                    // trigger 0 recomputations of ModuleItemTable!
                    let mut exported_fn_digests = BTreeMap::new();
                    for (_, header) in tree.items().iter() {
                        if header.import.is_some()
                            || header.key.kind == ItemKind::Component
                            || header.key.kind == ItemKind::Directive
                        {
                            continue;
                        }
                        let owner = OwnerId::new(f, header.key);
                        let body_fp = self.item_body_inner(owner)?;
                        if header.key.kind == ItemKind::Fn
                            && header.visibility != Visibility::Private
                        {
                            exported_fn_digests.insert(owner, body_fp);
                        }
                        edges.push(MemoKey::Item(Q::ItemBody, owner));
                    }
                    for &dep in targets.iter() {
                        if active.contains(&dep) || dep == f {
                            self.bodies(dep)?;
                            edges.push(MemoKey::File(Q::Hir, dep));
                            edges.push(MemoKey::File(Q::ModuleScope, dep));
                        } else {
                            edges.push(MemoKey::File(Q::ModuleItemTable, dep));
                        }
                    }
                    let key = MemoKey::File(Q::ModuleItemTable, f);
                    let mut precomputed = None;
                    let fixed = edges.len();
                    self.previous_functions(key, &mut edges)?;
                    if self.needs_compute(key, &edges)? {
                        let (snapshots, scopes, paths, _) = self.collect_reachable_files(f)?;
                        let empty_contracts = BTreeMap::new();
                        let empty_skins = BTreeMap::new();
                        let universe = SemaUniverse {
                            catalogs: None,
                            function_reads: Default::default(),
                            snapshots: &snapshots,
                            scopes: &scopes,
                            paths: &paths,
                            component_contracts: &empty_contracts,
                            skins: &empty_skins,
                        };
                        let mut resolver = HirResolver::new(&universe);
                        let mut table = resolver.build_module_item_table(f, self.package(f));
                        table.exported_fn_digests = exported_fn_digests;
                        edges.truncate(fixed);
                        self.function_edges(&mut edges, universe.function_reads.into_inner())?;
                        precomputed = Some(Arc::new(table));
                    }
                    let table = extract!(
                        self.stage(key, &edges, |_| {
                            Ok(Value::ModuleItemTable(
                                precomputed.take().ok_or(QueryError::InconsistentValue)?,
                            ))
                        })?,
                        ModuleItemTable
                    );
                    done.insert(f, table);
                }
            }
        }
        done.remove(&root).ok_or(QueryError::InconsistentValue)
    }

    /// Computes non-component semantic and taint diagnostics for `file` with early cutoff.
    pub(super) fn module_non_component_diagnostics_inner(
        &mut self,
        file: FileId,
        ctx: CatalogCtxId,
    ) -> Result<Arc<[CompilerDiagnostic]>, QueryError> {
        let key = MemoKey::FileInCtx(Q::ModuleDiagnostics, file, ctx);
        if let Some(v) = self.current(key) {
            return Ok(extract!(v, ModuleDiagnostics));
        }
        let tree = self.items(file)?;
        let _ = self.module_scope_inner(file)?;
        let _ = self.module_item_table_inner(file)?;
        let mut edges = vec![
            MemoKey::Global(Q::ControlCatalog),
            MemoKey::Global(Q::HostTags),
            MemoKey::File(Q::ItemTree, file),
            MemoKey::File(Q::ModuleScope, file),
            MemoKey::File(Q::ModuleItemTable, file),
        ];
        self.imported_tables(file, &mut edges)?;
        let mut owners = Vec::new();
        for (_, header) in tree.items().iter() {
            if header.import.is_some()
                || header.key.kind == ItemKind::Component
                || header.key.kind == ItemKind::Directive
            {
                continue;
            }
            let owner = OwnerId::new(file, header.key);
            let _ = self.item_body_inner(owner)?;
            edges.push(MemoKey::Item(Q::ItemBody, owner));
            owners.push(owner);
        }
        let mut precomputed = None;
        let fixed = edges.len();
        self.previous_functions(key, &mut edges)?;
        if self.needs_compute(key, &edges)? {
            let (snapshots, scopes, paths, skins) = self.collect_reachable_files(file)?;
            let empty_contracts = BTreeMap::new();
            let universe = SemaUniverse {
                catalogs: self.catalogs_for_file(file, ctx),
                function_reads: Default::default(),
                snapshots: &snapshots,
                scopes: &scopes,
                paths: &paths,
                component_contracts: &empty_contracts,
                skins: &skins,
            };
            let mut diags = Vec::new();
            for owner in owners {
                let out = check_non_component_body(&universe, owner);
                diags.extend(out.diagnostics);
            }
            sort_dedup_diagnostics(&mut diags);
            edges.truncate(fixed);
            self.function_edges(&mut edges, universe.function_reads.into_inner())?;
            precomputed = Some(Arc::<[CompilerDiagnostic]>::from(diags));
        }
        Ok(extract!(
            self.stage(key, &edges, |_| {
                Ok(Value::ModuleDiagnostics(
                    precomputed.take().ok_or(QueryError::InconsistentValue)?,
                ))
            })?,
            ModuleDiagnostics
        ))
    }

    /// Computes the body-fingerprint-independent [`ComponentContract`] for `owner`.
    pub fn component_contract(
        &mut self,
        owner: OwnerId,
    ) -> Result<Arc<ComponentContract>, QueryError> {
        self.request(|db| {
            let ctx = db.catalog_ctx_for_root(db.package(owner.file));
            db.component_contract_inner(owner, ctx)
        })
    }

    /// Computes the complete [`ComponentSummary`] (including live rendered-host slot
    /// projections and structural digest) for `owner`.
    pub fn component_summary(
        &mut self,
        owner: OwnerId,
    ) -> Result<Arc<ComponentSummary>, QueryError> {
        self.request(|db| {
            let ctx = db.catalog_ctx_for_root(db.package(owner.file));
            db.component_summary_inner(owner, ctx)
        })
    }

    /// Computes all [`ComponentSummary`] records declared in `file`, in canonical `OwnerId` order.
    pub fn file_component_summaries(
        &mut self,
        file: FileId,
    ) -> Result<Arc<[Arc<ComponentSummary>]>, QueryError> {
        self.request(|db| {
            let ctx = db.catalog_ctx_for_root(db.package(file));
            let tree = db.items(file)?;
            let mut owners: Vec<OwnerId> = tree
                .items()
                .iter()
                .filter_map(|(_, h)| {
                    (h.import.is_none() && h.key.kind == ItemKind::Component)
                        .then_some(OwnerId::new(file, h.key))
                })
                .collect();
            owners.sort();
            let mut out = Vec::with_capacity(owners.len());
            for owner in owners {
                out.push(db.component_summary_inner(owner, ctx)?);
            }
            Ok(Arc::from(out))
        })
    }

    /// Runs full semantic checking (item signatures, typed bodies, taint firewall, and
    /// component summaries) for `file`.
    pub fn module_semantics(&mut self, file: FileId) -> Result<Arc<ModuleSemantics>, QueryError> {
        self.request(|db| {
            let ctx = db.catalog_ctx_for_root(db.package(file));
            db.module_semantics_inner(file, ctx)
        })
    }

    pub(super) fn module_semantics_inner(
        &mut self,
        file: FileId,
        ctx: CatalogCtxId,
    ) -> Result<Arc<ModuleSemantics>, QueryError> {
        let key = MemoKey::FileInCtx(Q::ModuleSemantics, file, ctx);
        if let Some(v) = self.current(key) {
            return Ok(extract!(v, ModuleSema));
        }
        let tree = self.items(file)?;
        self.bodies(file)?;
        let scope = self.module_scope_inner(file)?;
        let items = self.module_item_table_inner(file)?;
        let mut edges = vec![
            MemoKey::Global(Q::ControlCatalog),
            MemoKey::Global(Q::HostTags),
            MemoKey::File(Q::ItemTree, file),
            MemoKey::File(Q::Hir, file),
            MemoKey::File(Q::ModuleScope, file),
            MemoKey::File(Q::ModuleItemTable, file),
        ];
        self.imported_tables(file, &mut edges)?;
        let mut comp_owners = Vec::new();
        let mut non_comp_owners = Vec::new();
        let mut comp_summaries = BTreeMap::new();
        for (_, header) in tree.items().iter() {
            if header.import.is_some() || header.key.kind == ItemKind::Directive {
                continue;
            }
            let owner = OwnerId::new(file, header.key);
            if header.key.kind == ItemKind::Component {
                let summary = self.component_summary_inner(owner, ctx)?;
                edges.push(MemoKey::ItemInCtx(Q::ComponentSummary, owner, ctx));
                comp_summaries.insert(owner, summary);
                comp_owners.push(owner);
            } else {
                non_comp_owners.push(owner);
            }
        }
        let mut precomputed = None;
        let fixed = edges.len();
        self.previous_functions(key, &mut edges)?;
        if self.needs_compute(key, &edges)? {
            let (snapshots, scopes, paths, skins) = self.collect_reachable_files(file)?;
            let mut contracts = BTreeMap::new();
            for (&c, s) in &comp_summaries {
                contracts.insert(c, Arc::new(s.contract.clone()));
                for &callee in &s.contract.callees {
                    if let Ok(cc) = self.component_contract_inner(callee, ctx) {
                        contracts.insert(callee, cc);
                    }
                }
            }
            let universe = SemaUniverse {
                catalogs: self.catalogs_for_file(file, ctx),
                function_reads: Default::default(),
                snapshots: &snapshots,
                scopes: &scopes,
                paths: &paths,
                component_contracts: &contracts,
                skins: &skins,
            };
            let mut bodies: BTreeMap<OwnerId, Arc<TypedBody>> = BTreeMap::new();
            let mut diagnostics = Vec::new();
            diagnostics.extend(scope.diagnostics.iter().cloned());
            diagnostics.extend(items.diagnostics.iter().cloned());
            for owner in non_comp_owners {
                let out = check_non_component_body(&universe, owner);
                diagnostics.extend(out.diagnostics);
                bodies.insert(owner, Arc::new(out.typed));
            }
            for owner in comp_owners {
                if let Some(summary) = comp_summaries.get(&owner) {
                    diagnostics.extend(summary.diagnostics.iter().cloned());
                    let out = check_component_body(
                        &universe,
                        owner,
                        &BTreeMap::new(),
                        summary.wraps(),
                        None,
                    );
                    bodies.insert(owner, Arc::new(out.typed));
                }
            }
            sort_dedup_diagnostics(&mut diagnostics);
            edges.truncate(fixed);
            self.function_edges(&mut edges, universe.function_reads.into_inner())?;
            precomputed = Some(Arc::new(ModuleSemantics {
                file,
                package: self.package(file),
                items: items.clone(),
                bodies,
                diagnostics,
            }));
        }
        Ok(extract!(
            self.stage(key, &edges, |_| {
                Ok(Value::ModuleSema(
                    precomputed.take().ok_or(QueryError::InconsistentValue)?,
                ))
            })?,
            ModuleSema
        ))
    }

    pub(super) fn component_contract_inner(
        &mut self,
        owner: OwnerId,
        ctx: CatalogCtxId,
    ) -> Result<Arc<ComponentContract>, QueryError> {
        let key = MemoKey::ItemInCtx(Q::ComponentContract, owner, ctx);
        if let Some(v) = self.current(key) {
            return Ok(extract!(v, CompContract));
        }
        self.evaluate_component_dag(owner, false, ctx)?;
        let v = self.current(key).ok_or(QueryError::InconsistentValue)?;
        Ok(extract!(v, CompContract))
    }

    pub(super) fn component_summary_inner(
        &mut self,
        owner: OwnerId,
        ctx: CatalogCtxId,
    ) -> Result<Arc<ComponentSummary>, QueryError> {
        let key = MemoKey::ItemInCtx(Q::ComponentSummary, owner, ctx);
        if let Some(v) = self.current(key) {
            return Ok(extract!(v, CompSummary));
        }
        self.evaluate_component_dag(owner, true, ctx)?;
        let v = self.current(key).ok_or(QueryError::InconsistentValue)?;
        Ok(extract!(v, CompSummary))
    }

    /// Evaluates the reachable component call subgraph rooted at `root` in bottom-up
    /// Kosaraju SCC order, handling `@max_depth` recursive cycles cleanly while preserving
    /// strict per-component early cutoff on every acyclic component.
    fn evaluate_component_dag(
        &mut self,
        root: OwnerId,
        need_root_summary: bool,
        ctx: CatalogCtxId,
    ) -> Result<(), QueryError> {
        // 1. Discover reachable component call graph using only ComponentBody + ModuleScope.
        let mut graph: BTreeMap<OwnerId, BTreeSet<OwnerId>> = BTreeMap::new();
        let mut delegated_map: BTreeMap<OwnerId, BTreeSet<OwnerId>> = BTreeMap::new();
        let mut need_summary: BTreeSet<OwnerId> = BTreeSet::new();
        if need_root_summary {
            need_summary.insert(root);
        }
        let mut stack = vec![root];
        while let Some(c) = stack.pop() {
            if graph.contains_key(&c) {
                continue;
            }
            let _ = self.item_body_inner(c)?;
            let tree = self.items(c.file)?;
            let hir = self.bodies(c.file)?;
            let item_id = tree
                .items()
                .iter()
                .find_map(|(id, h)| (h.key == c.local).then_some(id))
                .ok_or(QueryError::InconsistentValue)?;
            let body = hir.body(item_id).ok_or(QueryError::InconsistentValue)?;
            let scope = self.module_scope_inner(c.file)?;
            let _ = self.module_item_table_inner(c.file)?;
            let (callees, delegated) = direct_component_callees(body, &scope);
            // If `c` needs its summary AND delegates a slot from `d`, then `d` also needs its summary.
            if need_summary.contains(&c) {
                for &d in &delegated {
                    need_summary.insert(d);
                }
            }
            for &callee in &callees {
                if !graph.contains_key(&callee) {
                    stack.push(callee);
                }
            }
            graph.insert(c, callees);
            delegated_map.insert(c, delegated);
        }
        // Propagate `need_summary` backwards along delegated edges in case an already-visited
        // node became a delegated target from a later-discovered caller.
        let mut changed = true;
        while changed {
            changed = false;
            for (&caller, dels) in &delegated_map {
                if need_summary.contains(&caller) {
                    for &d in dels {
                        if need_summary.insert(d) {
                            changed = true;
                        }
                    }
                }
            }
        }

        // 2. Partition into SCCs in callee-first topological order.
        let sccs = component_sccs(&graph);

        for group in sccs {
            // A cached member can still close a back edge to an uncached caller.
            // Reuse only after discovery, and only for an entire verified SCC.
            if group.iter().all(|&member| {
                self.current(MemoKey::ItemInCtx(Q::ComponentContract, member, ctx))
                    .is_some()
                    && (!need_summary.contains(&member)
                        || self
                            .current(MemoKey::ItemInCtx(Q::ComponentSummary, member, ctx))
                            .is_some())
            }) {
                continue;
            }
            let is_cyclic = group.len() > 1
                || group
                    .first()
                    .is_some_and(|first| graph.get(first).is_some_and(|deps| deps.contains(first)));
            if !is_cyclic {
                let c = group[0];
                let callees = graph.get(&c).cloned().unwrap_or_default();
                let delegated = delegated_map.get(&c).cloned().unwrap_or_default();
                let want_summary = need_summary.contains(&c);
                self.eval_acyclic_component(c, &callees, &delegated, want_summary, ctx)?;
            } else {
                self.eval_cyclic_scc(&group, &graph, &delegated_map, &need_summary, ctx)?;
            }
        }
        Ok(())
    }

    fn eval_acyclic_component(
        &mut self,
        owner: OwnerId,
        callees: &BTreeSet<OwnerId>,
        delegated: &BTreeSet<OwnerId>,
        want_summary: bool,
        ctx: CatalogCtxId,
    ) -> Result<(), QueryError> {
        let contract_key = MemoKey::ItemInCtx(Q::ComponentContract, owner, ctx);
        let summary_key = MemoKey::ItemInCtx(Q::ComponentSummary, owner, ctx);

        // Fetch already-computed downstream callee contracts (and summaries ONLY for delegated callees).
        let mut callee_contracts = BTreeMap::new();
        let mut callee_summaries = BTreeMap::new();
        let mut contract_edges = vec![
            MemoKey::Global(Q::ControlCatalog),
            MemoKey::Global(Q::HostTags),
            MemoKey::Item(Q::ItemBody, owner),
            MemoKey::File(Q::ModuleScope, owner.file),
            MemoKey::File(Q::ModuleItemTable, owner.file),
        ];
        self.imported_tables(owner.file, &mut contract_edges)?;
        for &callee in callees {
            let key = MemoKey::ItemInCtx(Q::ComponentContract, callee, ctx);
            let cc = self.current(key).ok_or(QueryError::InconsistentValue)?;
            let cc = extract!(cc, CompContract);
            contract_edges.push(key);
            callee_contracts.insert(callee, cc);
        }
        self.instantiation_edges(&mut callee_contracts, &mut contract_edges, ctx)?;
        let mut summary_edges = contract_edges.clone();
        if want_summary {
            for &del in delegated {
                let key = MemoKey::ItemInCtx(Q::ComponentSummary, del, ctx);
                let cs = self.current(key).ok_or(QueryError::InconsistentValue)?;
                let cs = extract!(cs, CompSummary);
                summary_edges.push(key);
                callee_summaries.insert(del, cs);
            }
        }

        let contract_fixed = contract_edges.len();
        let summary_fixed = summary_edges.len();
        self.previous_functions(contract_key, &mut contract_edges)?;
        if want_summary {
            self.previous_functions(summary_key, &mut summary_edges)?;
        }
        let contract_stale = self.needs_compute(contract_key, &contract_edges)?;
        let summary_stale = want_summary && self.needs_compute(summary_key, &summary_edges)?;

        let mut computed_contract: Option<Arc<ComponentContract>> = None;
        let mut computed_summary: Option<Arc<ComponentSummary>> = None;

        if contract_stale || summary_stale {
            let (snapshots, scopes, paths, skins) =
                self.collect_component_universe_files(owner, callees)?;
            let universe = SemaUniverse {
                catalogs: self.catalogs_for_file(owner.file, ctx),
                function_reads: Default::default(),
                snapshots: &snapshots,
                scopes: &scopes,
                paths: &paths,
                component_contracts: &callee_contracts,
                skins: &skins,
            };
            let summary = compute_component_summary(&universe, owner, &callee_summaries)
                .ok_or(QueryError::InconsistentValue)?;
            let reads = universe.function_reads.into_inner();
            contract_edges.truncate(contract_fixed);
            summary_edges.truncate(summary_fixed);
            self.function_edges(&mut contract_edges, reads.clone())?;
            self.function_edges(&mut summary_edges, reads)?;
            computed_contract = Some(Arc::new(summary.contract.clone()));
            computed_summary = Some(Arc::new(summary));
        }

        self.stage(contract_key, &contract_edges, |_| {
            Ok(Value::CompContract(
                computed_contract
                    .take()
                    .ok_or(QueryError::InconsistentValue)?,
            ))
        })?;

        if want_summary {
            self.stage(summary_key, &summary_edges, |_| {
                Ok(Value::CompSummary(
                    computed_summary
                        .take()
                        .ok_or(QueryError::InconsistentValue)?,
                ))
            })?;
        }
        Ok(())
    }

    fn eval_cyclic_scc(
        &mut self,
        group: &[OwnerId],
        graph: &BTreeMap<OwnerId, BTreeSet<OwnerId>>,
        delegated_map: &BTreeMap<OwnerId, BTreeSet<OwnerId>>,
        need_summary: &BTreeSet<OwnerId>,
        ctx: CatalogCtxId,
    ) -> Result<(), QueryError> {
        let group_set: BTreeSet<OwnerId> = group.iter().copied().collect();
        let mut shared_edges = vec![
            MemoKey::Global(Q::ControlCatalog),
            MemoKey::Global(Q::HostTags),
        ];
        let mut files = BTreeSet::new();
        let mut ext_callees = BTreeSet::new();
        let mut ext_contracts = BTreeMap::new();
        let mut ext_summaries = BTreeMap::new();

        for &member in group {
            shared_edges.push(MemoKey::Item(Q::ItemBody, member));
            if files.insert(member.file) {
                shared_edges.push(MemoKey::File(Q::ModuleScope, member.file));
                shared_edges.push(MemoKey::File(Q::ModuleItemTable, member.file));
                self.imported_tables(member.file, &mut shared_edges)?;
            }
            if let Some(callees) = graph.get(&member) {
                for &callee in callees {
                    if !group_set.contains(&callee) && ext_callees.insert(callee) {
                        let key = MemoKey::ItemInCtx(Q::ComponentContract, callee, ctx);
                        let cc = self.current(key).ok_or(QueryError::InconsistentValue)?;
                        let cc = extract!(cc, CompContract);
                        shared_edges.push(key);
                        ext_contracts.insert(callee, cc);
                    }
                }
            }
            if need_summary.contains(&member)
                && let Some(dels) = delegated_map.get(&member)
            {
                for &del in dels {
                    if !group_set.contains(&del) && !ext_summaries.contains_key(&del) {
                        let key = MemoKey::ItemInCtx(Q::ComponentSummary, del, ctx);
                        let cs = self.current(key).ok_or(QueryError::InconsistentValue)?;
                        let cs = extract!(cs, CompSummary);
                        shared_edges.push(key);
                        ext_summaries.insert(del, cs);
                    }
                }
            }
        }

        self.instantiation_edges(&mut ext_contracts, &mut shared_edges, ctx)?;
        let fixed = shared_edges.len();
        self.previous_functions(
            MemoKey::ItemInCtx(Q::ComponentContract, group[0], ctx),
            &mut shared_edges,
        )?;
        let mut any_stale = false;
        for &member in group {
            if self.needs_compute(
                MemoKey::ItemInCtx(Q::ComponentContract, member, ctx),
                &shared_edges,
            )? {
                any_stale = true;
            }
            if need_summary.contains(&member)
                && self.needs_compute(
                    MemoKey::ItemInCtx(Q::ComponentSummary, member, ctx),
                    &shared_edges,
                )?
            {
                any_stale = true;
            }
        }

        let mut final_summaries: BTreeMap<OwnerId, ComponentSummary> = BTreeMap::new();
        if any_stale {
            let mut all_callees = ext_callees.clone();
            all_callees.extend(group.iter().copied());
            let mut snapshots = BTreeMap::new();
            let mut scopes = BTreeMap::new();
            let mut paths = BTreeMap::new();
            let mut skins = BTreeMap::new();
            for &member in group {
                let (sn, sc, pa, sk) =
                    self.collect_component_universe_files(member, &all_callees)?;
                snapshots.extend(sn);
                scopes.extend(sc);
                paths.extend(pa);
                skins.extend(sk);
            }

            // Build restricted SCC subgraph for bounded-recursion E216 validation.
            let mut scc_graph = BTreeMap::new();
            for &member in group {
                let intra = graph
                    .get(&member)
                    .map(|s| s.intersection(&group_set).copied().collect())
                    .unwrap_or_default();
                scc_graph.insert(member, intra);
            }

            // Revisit callers whenever a downstream recursive contract changes.
            let mut contracts = ext_contracts.clone();
            let mut summaries_arc = ext_summaries.clone();
            let mut scc_diags: BTreeMap<OwnerId, Vec<CompilerDiagnostic>> = BTreeMap::new();
            {
                let universe = SemaUniverse {
                    catalogs: self.catalogs_for_file(group[0].file, ctx),
                    function_reads: Default::default(),
                    snapshots: &snapshots,
                    scopes: &scopes,
                    paths: &paths,
                    component_contracts: &contracts,
                    skins: &skins,
                };
                let (_, diags) = analyze_component_dag(&scc_graph, &universe);
                for diag in diags {
                    // Attach to matching member by file path (or first member).
                    let target = group
                        .iter()
                        .copied()
                        .find(|m| {
                            paths.get(&m.file).map(String::as_str) == Some(diag.path.as_str())
                        })
                        .unwrap_or(group[0]);
                    scc_diags.entry(target).or_default().push(diag);
                }
            }
            let mut pending = std::collections::VecDeque::from(group.to_vec());
            let mut queued = group_set.clone();
            let mut reads = BTreeSet::new();
            // Bound malformed or oscillating recursive projections by the frozen
            // specialization budget (32 clones per SCC member).
            let mut remaining = group.len().saturating_mul(32);
            while let Some(member) = pending.pop_front() {
                queued.remove(&member);
                let universe = SemaUniverse {
                    catalogs: self.catalogs_for_file(member.file, ctx),
                    function_reads: Default::default(),
                    snapshots: &snapshots,
                    scopes: &scopes,
                    paths: &paths,
                    component_contracts: &contracts,
                    skins: &skins,
                };
                let mut sum = compute_component_summary(&universe, member, &summaries_arc)
                    .ok_or(QueryError::InconsistentValue)?;
                reads.extend(universe.function_reads.into_inner());
                if let Some(extra) = scc_diags.get(&member) {
                    sum.diagnostics.extend(extra.iter().cloned());
                    sort_dedup_diagnostics(&mut sum.diagnostics);
                    sum.digest = recompute_summary_digest(&sum);
                }
                if final_summaries.get(&member) == Some(&sum) {
                    continue;
                }
                contracts.insert(member, Arc::new(sum.contract.clone()));
                summaries_arc.insert(member, Arc::new(sum.clone()));
                final_summaries.insert(member, sum);
                remaining -= 1;
                if remaining == 0 {
                    break;
                }
                for (&caller, targets) in &scc_graph {
                    if targets.contains(&member) && queued.insert(caller) {
                        pending.push_back(caller);
                    }
                }
            }
            shared_edges.truncate(fixed);
            self.function_edges(&mut shared_edges, reads)?;
        }

        for &member in group {
            let mut contract_opt = final_summaries
                .get(&member)
                .map(|s| Arc::new(s.contract.clone()));
            self.stage(
                MemoKey::ItemInCtx(Q::ComponentContract, member, ctx),
                &shared_edges,
                |_| {
                    Ok(Value::CompContract(
                        contract_opt.take().ok_or(QueryError::InconsistentValue)?,
                    ))
                },
            )?;
            if need_summary.contains(&member) {
                let mut summary_opt = final_summaries.remove(&member).map(Arc::new);
                self.stage(
                    MemoKey::ItemInCtx(Q::ComponentSummary, member, ctx),
                    &shared_edges,
                    |_| {
                        Ok(Value::CompSummary(
                            summary_opt.take().ok_or(QueryError::InconsistentValue)?,
                        ))
                    },
                )?;
            }
        }
        Ok(())
    }

    fn collect_component_universe_files(
        &mut self,
        owner: OwnerId,
        callees: &BTreeSet<OwnerId>,
    ) -> Result<UniverseFiles, QueryError> {
        let mut seeds = BTreeSet::new();
        seeds.insert(owner.file);
        for &callee in callees {
            seeds.insert(callee.file);
        }
        self.collect_reachable_from_seeds(&seeds)
    }

    pub(super) fn collect_reachable_files(
        &mut self,
        root: FileId,
    ) -> Result<UniverseFiles, QueryError> {
        let mut seeds = BTreeSet::new();
        seeds.insert(root);
        self.collect_reachable_from_seeds(&seeds)
    }

    fn collect_reachable_from_seeds(
        &mut self,
        seeds: &BTreeSet<FileId>,
    ) -> Result<UniverseFiles, QueryError> {
        let mut snapshots = BTreeMap::new();
        let mut scopes = BTreeMap::new();
        let mut paths = BTreeMap::new();
        let mut skins = BTreeMap::new();
        let mut stack: Vec<FileId> = seeds.iter().copied().collect();

        while let Some(f) = stack.pop() {
            if snapshots.contains_key(&f) {
                continue;
            }
            let snap = ModuleSnapshot::new(f, self.lower(f)?);
            let scope = self.module_scope_inner(f)?;
            // Reuse already-staged ModuleItemTable skins when present to avoid re-entering
            // `module_item_table_inner` while `module_item_table_inner` itself is building.
            if let Some(v) = self.current(MemoKey::File(Q::ModuleItemTable, f)) {
                let table = extract!(v, ModuleItemTable);
                for (&s_owner, skin) in &table.skins {
                    skins.insert(s_owner, skin.clone());
                }
            }
            for &dep in scope.direct_imports.values() {
                if !snapshots.contains_key(&dep) {
                    stack.push(dep);
                }
            }
            paths.insert(f, self.file_path(f));
            snapshots.insert(f, snap);
            scopes.insert(f, scope);
        }
        Ok((snapshots, scopes, paths, skins))
    }
}

fn component_sccs(graph: &BTreeMap<OwnerId, BTreeSet<OwnerId>>) -> Vec<Vec<OwnerId>> {
    let mut rev: BTreeMap<OwnerId, Vec<OwnerId>> = BTreeMap::new();
    for (&u, edges) in graph {
        rev.entry(u).or_default();
        for &v in edges {
            if graph.contains_key(&v) {
                rev.entry(v).or_default().push(u);
            }
        }
    }
    let mut visited = BTreeSet::new();
    let mut order = Vec::with_capacity(graph.len());
    for &root in graph.keys() {
        if visited.contains(&root) {
            continue;
        }
        let mut stack = vec![(root, false)];
        while let Some((u, exit)) = stack.pop() {
            if exit {
                order.push(u);
            } else if visited.insert(u) {
                stack.push((u, true));
                if let Some(edges) = graph.get(&u) {
                    for &v in edges {
                        if graph.contains_key(&v) && !visited.contains(&v) {
                            stack.push((v, false));
                        }
                    }
                }
            }
        }
    }
    visited.clear();
    let mut sccs = Vec::new();
    for root in order.into_iter().rev() {
        if visited.contains(&root) {
            continue;
        }
        let mut group = Vec::new();
        let mut stack = vec![root];
        while let Some(u) = stack.pop() {
            if visited.insert(u) {
                group.push(u);
                if let Some(parents) = rev.get(&u) {
                    for &p in parents {
                        if !visited.contains(&p) {
                            stack.push(p);
                        }
                    }
                }
            }
        }
        group.sort();
        sccs.push(group);
    }
    // Reverse so callees appear before callers.
    sccs.reverse();
    sccs
}

fn recompute_summary_digest(summary: &ComponentSummary) -> u64 {
    let mut hasher = crate::Blake3Hasher::new();
    hasher.update(&summary.digest.to_le_bytes());
    for diag in &summary.diagnostics {
        hasher.update(diag.code.as_bytes());
        hasher.update(&[0]);
        hasher.update(diag.message.as_bytes());
        hasher.update(&[0]);
    }
    u64::from_le_bytes(hasher.finalize()[..8].try_into().unwrap_or([0; 8]))
}
