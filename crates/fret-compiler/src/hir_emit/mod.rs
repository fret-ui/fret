//! Projection from typed declarations into the v1 section encoders.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::{
    CompilerDiagnostic, PackageRole, blake3_64,
    emit::{
        self, Strings,
        container::{self, Section},
        dag::{self, Constant, Dag, Expr, ExprKind as E},
        host_bus::{self, HostBus},
    },
    hir::*,
    model::{
        expr::{length_bits, property_type},
        types::Types,
    },
    query::{Inputs, PackageId, QueryError},
    sema::{self, ConstValue as V, HirResolver, lut::ThemeSkinLut},
};
use fret_loader::{RomRecordTag as Tag, *};
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod attachments;
mod expression;
pub(crate) use expression::DefaultEnv;
mod guards;
mod host_slots;
mod layouts;
pub(crate) mod library;
pub(crate) mod material_meta;
mod metrics;
mod projection;
mod records;
pub(crate) mod resources;
mod tokens;

type InstanceKey = (OwnerId, sema::types::TypeSubst, NativeInputs, u16);

#[derive(Default)]
struct Layout {
    slot: u16,
    state: u16,
    depth: u16,
    pruned_ifs: HashMap<Block, bool>,
    annotations: Vec<(Handle<HirType>, u16)>,
    layouts: Vec<(ExprId, u16)>,
    omitted_lets: std::collections::HashSet<Block>,
    subst: sema::types::TypeSubst,
    calls: BTreeMap<Handle<HirNode>, usize>,
    caller: Option<(usize, NodeId)>,
    reserved: u16,
    events: BTreeMap<String, Payload>,
    outputs: BTreeMap<String, BTreeMap<String, (u16, u16)>>,
}
type NativeInputs = BTreeMap<String, (Option<sema::TypeId>, String)>;

const INVALID: LoadError = LoadError::InvalidHeaderOrDigest;
const CAP: LoadError = LoadError::QuotaExceededFailClosed;
type Result<T> = std::result::Result<T, LoadError>;

fn count(n: usize) -> Result<u32> {
    n.try_into().map_err(|_| CAP)
}
fn short(n: usize) -> Result<u16> {
    n.try_into().map_err(|_| CAP)
}
fn words(bytes: &mut Vec<u8>, values: impl IntoIterator<Item = u32>) {
    for n in values {
        bytes.extend(n.to_le_bytes());
    }
}
fn halves(bytes: &mut Vec<u8>, values: impl IntoIterator<Item = u16>) {
    for n in values {
        bytes.extend(n.to_le_bytes());
    }
}
fn section(kind: SectionKind, count: u32, bytes: Vec<u8>) -> Section {
    Section { kind, count, bytes }
}
pub(crate) fn error(e: LoadError) -> QueryError {
    QueryError::PackageLoad(vec![CompilerDiagnostic::error(
        e.diagnostic_code(),
        "fret.toml",
        None,
        format!("failed to encode ABI v1 bundle: {e}"),
    )])
}

type FunctionResult = (BTreeMap<String, Expr>, Expr);
type ExternBinding = (OwnerId, Option<String>, String, bool, u16);
type Payload = Vec<(Option<String>, u16)>;

struct BindingMeta {
    dag: u32,
    style_prop: Option<String>,
    pkg: PackageId,
}

struct BuiltOwner {
    name: String,
    id: u16,
    rank: usize,
    origin: OwnerId,
    kind: DagOwnerKind,
    bindings: Vec<Binding>,
    records: Vec<records::Record>,
    params: Vec<(u16, u16)>,
    guards: Vec<u32>,
}

#[derive(Default)]
struct Image {
    attachments: attachments::Tables,
    expanded_spreads: u32,
    wide: bool,
    diagnostic: Option<CompilerDiagnostic>,
    profile: MountProfile,
    typed: BTreeMap<OwnerId, std::sync::Arc<sema::TypedBody>>,
    externs: BTreeMap<String, ExternBinding>,
    slot_fields: BTreeMap<(OwnerId, String), Payload>,
    events: BTreeMap<(OwnerId, String), Payload>,
    actions: BTreeMap<(OwnerId, Option<String>), (String, Payload)>,
    max_depths: BTreeMap<OwnerId, projection::MaxDepthBound>,
    recursion_groups: BTreeMap<OwnerId, OwnerId>,
    recursion_clone_counts: BTreeMap<OwnerId, usize>,
    outputs: BTreeMap<(OwnerId, String), BTreeMap<String, (u16, u16)>>,
    row_entries: BTreeMap<OwnerId, String>,
    active_functions: BTreeSet<OwnerId>,
    builtin_folds: crate::model::tokens::FoldMemo,
    declaration_results: BTreeMap<(OwnerId, Option<u16>), Expr>,
    // Only nested pure calls in the same root expansion share results.
    function_results: BTreeMap<(OwnerId, Option<u16>), FunctionResult>,
    strings: Strings,
    types: Types,
    encoded: Option<crate::model::types::EncodedTypes>,
    layouts: BTreeMap<(OwnerId, ExprId), u16>,
    instances: BTreeMap<InstanceKey, usize>,
    projections: BTreeMap<usize, Layout>,
    active_ranks: BTreeMap<OwnerId, usize>,
    rank_ids: BTreeMap<usize, u16>,
    owner_ranks: BTreeMap<u16, usize>,
    next_rank: usize,
    controllers: BTreeMap<OwnerId, String>,
    ranks: BTreeMap<OwnerId, usize>,

    staged: BTreeMap<u16, (Vec<Binding>, Vec<records::Record>)>,
    compiling: BTreeSet<u16>,

    origins: BTreeMap<u16, OwnerId>,
    // Public signatures identify declarations by source location. Encoded
    // bundles use the canonical module rank and item index instead.
    interface_origins: Option<BTreeMap<(usize, u32), OwnerId>>,
    projected: BTreeMap<sema::TypeId, u16>,
    substitutions: BTreeMap<OwnerId, sema::types::TypeSubst>,
    annotations: BTreeMap<(OwnerId, Handle<HirType>), u16>,
    contexts: BTreeMap<OwnerId, (u16, u16, Option<ExprId>)>,
    channels: BTreeMap<OwnerId, u16>,
    next_context: u16,
    fonts: BTreeMap<(PackageId, String), u32>,
    messages: BTreeMap<(PackageId, String), u16>,
    assets: BTreeMap<(PackageId, String), u32>,
    asset_entries: BTreeMap<(PackageId, String, u8), u32>,
    bus: HostBus,
    globals: BTreeMap<(OwnerId, Option<String>), Expr>,
    dags: Vec<Dag>,
    binding_meta: Vec<BindingMeta>,
    metrics: Vec<emit::pools::Metrics>,
    metric_ids: BTreeMap<emit::pools::Metrics, u32>,
    metric_refs: BTreeMap<u32, u32>,
    locales: BTreeSet<String>,
    pools: emit::pools::StaticPools,
    static_refs: BTreeMap<u32, (u8, u32)>,
    owners: BTreeMap<OwnerId, u16>,
    skins: BTreeMap<OwnerId, u32>,
    text_style_ty: Option<u16>,
    schema_ids: BTreeMap<OwnerId, u16>,
    token_ids: BTreeMap<(OwnerId, String), (u16, u16, u16)>,
    host_schemas: BTreeMap<OwnerId, tokens::HostSchemaMeta>,
    imported_tokens: Vec<tokens::ImportedToken>,
    imported_token_ids: BTreeMap<(OwnerId, String), u16>,
    token_uses_hdr: bool,
    mod_extra_offscreen: u16,
    mod_composite_offscreen: u16,
    mod_max_blur: f32,
    tracks: Vec<u8>,
    frames: Vec<(u16, u32, f32, bool)>,

    next_slot: u16,
    global_state_end: u16,
    next_state: u16,
    survivors: Vec<u8>,
    emit_sources: Vec<EmitSourceSite>,
    material_sites: Vec<(String, Option<u16>, OwnerId, Handle<Attachment>)>,
    exported_tokens: BTreeMap<String, crate::ExportedTokenAbi>,
}

struct Binding {
    name: String,
    dag: u32,
    slot: u16,
}

struct Owner<'a, 'u> {
    id: u16,
    origin: OwnerId,
    kind: DagOwnerKind,
    body: &'a BodyHir,
    image: &'a mut Image,
    defaults: Option<&'a mut expression::DefaultSymbols<'u>>,
    resolver: &'a mut HirResolver<'u>,
    locals: BTreeMap<String, Expr>,
    bindings: Vec<Binding>,
    guards: Vec<u32>,
    params: Vec<(u16, u16)>,
    records: Vec<records::Record>,
    style: guards::StyleScope,
    depth: u16,
    pruned_ifs: HashMap<Block, bool>,
}

impl Owner<'_, '_> {
    /// Records the innermost source-spanned diagnostic when an unexpected `INVALID`
    /// lowering failure bubbles out of `hir_emit`, so compiler bugs never collapse
    /// into an opaque `fret.toml:1:1 [E608]` error without source location.
    pub(super) fn note_internal_error<T: crate::hir::BodyRecord + crate::hir::Mapped>(
        &mut self,
        handle: Handle<T>,
        stage: &str,
        err: LoadError,
    ) {
        if err == INVALID && self.image.diagnostic.is_none() {
            let span = self
                .resolver
                .universe
                .snapshot(self.origin.file)
                .and_then(|snap| sema::checked_span(snap, self.origin, handle));
            let path = self.resolver.universe.path(self.origin.file);
            self.image.diagnostic = Some(CompilerDiagnostic::error(
                err.diagnostic_code(),
                path,
                span,
                format!("internal ABI v1 lowering error during {stage}: {err}"),
            ));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NodeSourceSite {
    pub component: String,
    pub handle: Option<String>,
    pub owner: u16,
    pub record: u32,
    pub origin: OwnerId,
    pub node: Option<NodeId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EmitSourceSite {
    pub dag: u32,
    pub origin: OwnerId,
    pub expr: ExprId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MaterialShaderMeta {
    pub name: String,
    pub param_schema_hash: u64,
    pub byte_size: u32,
    pub params: Vec<crate::MaterialShaderParam>,
    pub sites: BTreeSet<(OwnerId, Handle<Attachment>)>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Product {
    pub bytes: std::sync::Arc<[u8]>,
    pub assets: Vec<(u8, Vec<u8>)>,
    pub atlas_references: Vec<String>,
    pub host_schema_hash: [u8; 16],
    pub presentation_hash: [u8; 16],
    pub admission: StaticAdmissionSummary,
    pub export_parts: BTreeMap<(String, String), u16>,
    pub exported_tokens: BTreeMap<String, crate::ExportedTokenAbi>,
    pub materials: BTreeMap<String, crate::MaterialAbi>,
    pub material_shaders: Vec<MaterialShaderMeta>,
    pub host_slots: BTreeMap<(String, String), crate::HostSlotPresence>,
    pub host_types: crate::HostTypes,
    pub node_sources: Vec<NodeSourceSite>,
    pub global_sources: BTreeMap<u16, String>,
    pub projected_sources: Vec<OwnerId>,
    pub emit_sources: Vec<EmitSourceSite>,
    pub row_templates: Vec<crate::RowTemplateEntry>,
    pub internal_row_entries: Vec<String>,
    pub asset_paths: BTreeMap<String, BTreeSet<String>>,
    pub icon_assets: Vec<([u8; 16], Vec<u8>)>,
}

fn expr_uses_hdr(expr: &Expr) -> bool {
    expr.preorder().any(|expr| match &expr.kind {
        E::Constant(Constant::Color(bits)) => bits.iter().take(3).any(|&b| f32::from_bits(b) > 1.0),
        E::Load {
            opcode: OP_LOAD_TOKEN,
            a: 1,
            b: 0 | 1,
        } => true,
        _ => false,
    })
}

pub(crate) fn encode(
    pkg: PackageId,
    i: &Inputs,
    lut: &impl std::borrow::Borrow<ThemeSkinLut>,
) -> std::result::Result<Product, QueryError> {
    let diagnostics: Vec<_> = i
        .libraries
        .values()
        .flat_map(|lib| &lib.diagnostics)
        .chain(
            i.summaries
                .values()
                .flat_map(|summary| &summary.diagnostics),
        )
        .chain(i.scopes.values().flat_map(|scope| &scope.diagnostics))
        .chain(i.tables.values().flat_map(|table| &table.diagnostics))
        .chain(
            i.typed
                .values()
                .filter_map(|body| body.emission_error.as_deref()),
        )
        .filter(|d| d.severity == crate::Severity::Error)
        .cloned()
        .collect();
    if !diagnostics.is_empty() {
        return Err(QueryError::PackageLoad(diagnostics));
    }
    // Diagnostics normally carry the failure. Fail closed if a cached semantic
    // projection retained poison without its originating diagnostic.
    let poison = sema::TypeId::ERROR;
    if i.typed
        .values()
        .any(|body| body.types.contains_error() || body.expr_types.contains(&Some(poison)))
        || i.tables.values().any(|table| {
            table.types.contains_error()
                || table.consts.values().any(|c| c.ty == poison)
                || table
                    .tokens
                    .values()
                    .flat_map(|s| s.slots.values())
                    .any(|s| s.ty == poison)
        })
        || i.contracts
            .values()
            .filter_map(|c| c.payloads.as_ref())
            .any(|p| {
                p.types.contains_error()
                    || p.fields
                        .events
                        .values()
                        .flatten()
                        .any(|(_, ty)| *ty == poison)
                    || p.fields
                        .slots
                        .values()
                        .flatten()
                        .any(|(_, ty)| *ty == poison)
            })
    {
        return Err(QueryError::InconsistentValue);
    }
    if i.specs
        .get(&pkg)
        .is_some_and(|spec| spec.role == PackageRole::Library)
    {
        return Err(QueryError::PackageLoad(vec![CompilerDiagnostic::error(
            "E601",
            "fret.toml",
            None,
            "library packages require an App or Mod entry for binary emission",
        )]));
    }
    let mut image = Image {
        profile: i.mount_profile,
        typed: i.typed.clone(),
        ..Image::default()
    };
    let result = bundle(pkg, i, lut.borrow(), &mut image);
    if let Some(d) = image.diagnostic {
        return Err(QueryError::PackageLoad(vec![d]));
    }
    result.map_err(error)
}

fn bundle(pkg: PackageId, i: &Inputs, lut: &ThemeSkinLut, image: &mut Image) -> Result<Product> {
    let spec = i.specs.get(&pkg).ok_or(INVALID)?;
    let manifest = spec.manifest.as_ref().ok_or(INVALID)?;
    let role = spec.role.bundle_role().ok_or(INVALID)?;
    let profile = i.mount_profile;
    let u = i.universe();
    let mut resolver = HirResolver::new(&u);

    let mut admission = StaticAdmissionSummary::default().with_pkg_semver(manifest.version);
    let mut order = Vec::new();
    let mut all = Vec::new();

    let mut schemas = Vec::new();
    let mut themes = Vec::new();
    let mut patches = Vec::new();
    let mut pending = vec![(spec.entry.ok_or(INVALID)?, false)];
    let mut reached = BTreeSet::new();
    // Snapshots expose public spellings, including re-exports. ROM endpoints
    // distinguish same-named dependency components by their defining owner.
    let mut public_names = BTreeMap::new();
    let mut reachable = BTreeSet::new();
    let mut calls: Vec<_> = i
        .libraries
        .get(&pkg)
        .ok_or(INVALID)?
        .components
        .keys()
        .copied()
        .collect();
    let mut modules = Vec::new();
    while let Some((file, done)) = pending.pop() {
        let snap = i.snapshots.get(&file).ok_or(INVALID)?;
        if !done {
            if !reached.insert(file) {
                continue;
            }
            pending.push((file, true));
            let scope = i.scopes.get(&file).ok_or(INVALID)?;
            let imports = snap
                .items()
                .imports()
                .map(|(_, p)| scope.direct_imports.get(p).copied().ok_or(INVALID))
                .collect::<Result<Vec<_>>>()?;
            pending.extend(imports.into_iter().rev().map(|f| (f, false)));
            continue;
        }
        modules.push(file);
    }

    let mut public_mounts: BTreeMap<String, OwnerId> = BTreeMap::new();
    let mut mount_entries: BTreeMap<OwnerId, Vec<String>> = BTreeMap::new();
    let mut row_templates: Vec<crate::RowTemplateEntry> = Vec::new();
    let mut internal_row_entries: BTreeSet<String> = BTreeSet::new();
    if role == BundleRole::App {
        let mut mount_names: BTreeMap<String, OwnerId> = BTreeMap::new();
        if let Some(entry_file) = spec.entry {
            if let Some(entry_scope) = i.scopes.get(&entry_file) {
                for (name, binding) in &entry_scope.public_surface {
                    if let sema::ResolvedBinding::Symbol(sym) = binding
                        && sym.kind == ItemKind::Component
                        && u.body(sym.owner).is_some_and(|(_, _, body)| {
                            sema::resolve::extract_type_params(body).is_empty()
                        })
                    {
                        mount_names.insert(name.clone(), sym.owner);
                    }
                }
            }
            if let Some(entry_snap) = i.snapshots.get(&entry_file) {
                for (id, h) in entry_snap.items().items().iter() {
                    if h.key.kind == ItemKind::Component
                        && let Some(body) = entry_snap.hir().body(id)
                        && sema::resolve::extract_type_params(body).is_empty()
                        && let Some(name) = entry_snap.items().name(id)
                    {
                        mount_names.insert(name.to_owned(), OwnerId::new(entry_file, h.key));
                    }
                }
            }
        }
        for file in spec.entry.into_iter().chain(spec.exports.values().copied()) {
            if let Some(scope) = i.scopes.get(&file) {
                for (name, binding) in &scope.public_surface {
                    if let sema::ResolvedBinding::Symbol(sym) = binding
                        && sym.kind == ItemKind::Component
                        && u.body(sym.owner).is_some_and(|(_, _, body)| {
                            sema::resolve::extract_type_params(body).is_empty()
                        })
                        && *mount_names.entry(name.clone()).or_insert(sym.owner) == sym.owner
                    {
                        public_mounts.insert(name.clone(), sym.owner);
                    }
                }
            }
        }
        let mut used_entry_names: BTreeSet<String> =
            crate::collect_btree_set(mount_names.keys().cloned());
        for (name, owner) in mount_names {
            mount_entries.entry(owner).or_default().push(name);
        }

        let entry_namespaces: BTreeMap<crate::query::FileId, String> = spec
            .entry
            .and_then(|entry_file| i.scopes.get(&entry_file))
            .map(|scope| {
                let mut map = BTreeMap::new();
                for (alias, binding) in &scope.local {
                    if let sema::ResolvedBinding::Namespace(ns) = binding {
                        map.entry(ns.file).or_insert_with(|| alias.clone());
                    }
                }
                map
            })
            .unwrap_or_default();

        let mut seen_refs: BTreeSet<(crate::query::FileId, String)> = BTreeSet::new();
        for &file in &modules {
            let snap = i.snapshots.get(&file).ok_or(INVALID)?;
            let mod_path = i.paths.get(&file).ok_or(INVALID)?;
            for (id, _) in snap.items().items().iter() {
                if let Some(b) = snap.hir().body(id) {
                    for name in projection::row_names(b) {
                        if !seen_refs.insert((file, name.clone())) {
                            continue;
                        }
                        if let Some(sym) = u.resolve(file, &name)
                            && sym.kind == ItemKind::Component
                            && let Some((_, _, body)) = u.body(sym.owner)
                            && sema::resolve::extract_type_params(body).is_empty()
                        {
                            calls.push(sym.owner);
                            let rom_entry = if let Some(existing) = mount_entries
                                .get(&sym.owner)
                                .and_then(|names| names.first())
                            {
                                existing.clone()
                            } else if let Some(existing) = image.row_entries.get(&sym.owner) {
                                existing.clone()
                            } else {
                                let preferred = if spec.entry == Some(file)
                                    && !used_entry_names.contains(&name)
                                {
                                    name.clone()
                                } else if let Some(alias) = entry_namespaces.get(&sym.owner.file)
                                    && !used_entry_names.contains(&format!("{alias}::{}", sym.name))
                                {
                                    format!("{alias}::{}", sym.name)
                                } else {
                                    let pkg_name = &i.specs.get(&sym.package).ok_or(INVALID)?.name;
                                    let base = format!("{pkg_name}::{}", sym.name);
                                    if !used_entry_names.contains(&base) {
                                        base
                                    } else {
                                        format!(
                                            "{base}@{}",
                                            i.module_rank.get(&sym.owner.file).ok_or(INVALID)?
                                        )
                                    }
                                };
                                used_entry_names.insert(preferred.clone());
                                internal_row_entries.insert(preferred.clone());
                                image.row_entries.insert(sym.owner, preferred.clone());
                                preferred
                            };
                            row_templates.push(crate::RowTemplateEntry {
                                path: mod_path.clone(),
                                reference: name,
                                rom_entry,
                            });
                        }
                    }
                }
            }
        }
    }
    // Retain re-exported owners even when no local body references them.
    for file in spec.entry.into_iter().chain(spec.exports.values().copied()) {
        let scope = i.scopes.get(&file).ok_or(INVALID)?;
        for binding in scope.public_surface.values() {
            crate::query::collect_binding_owners(binding, &mut calls);
        }
    }
    for &file in spec.files.keys() {
        if let Some(snap) = i.snapshots.get(&file) {
            calls.extend(
                snap.items()
                    .items()
                    .iter()
                    .filter(|(_, h)| {
                        matches!(
                            h.key.kind,
                            ItemKind::ModOverride | ItemKind::Skin | ItemKind::Keyframes
                        )
                    })
                    .map(|(_, h)| OwnerId::new(file, h.key)),
            );
        }
    }
    while let Some(id) = calls.pop() {
        if !reachable.insert(id) {
            continue;
        }
        let id_pkg = i.scopes.get(&id.file).ok_or(INVALID)?.package;
        if let Some(c) = i.libraries.get(&id_pkg).and_then(|lib| lib.component(id)) {
            calls.extend(c.contract.callees.iter().copied());
        }
        if let Some((_, _, body)) = u.body(id) {
            if !body.patches().is_empty()
                && let Some(scope) = u.scope(id.file)
            {
                for name in scope.local.keys() {
                    if let Some(sym) = u
                        .resolve(id.file, name)
                        .filter(|s| s.kind == ItemKind::Tokens)
                    {
                        calls.push(sym.owner);
                    }
                }
            }
            for (expr, value) in body.exprs().iter() {
                if let HirExpr::TokenRef(segs, ns) = value
                    && role == BundleRole::App
                {
                    let schema = segs
                        .get(body.names())
                        .ok_or(INVALID)?
                        .iter()
                        .take(usize::from(*ns) + 1)
                        .filter_map(|&k| body.text(k))
                        .collect::<Vec<_>>()
                        .join("::");
                    if let Some(sym) = u.resolve(id.file, &schema) {
                        calls.push(sym.owner);
                    }
                }
                if let Some(name) = sema::body_path_string(body, expr)
                    && let Some(sym) = u.resolve(id.file, &name)
                    && matches!(
                        sym.kind,
                        ItemKind::Skin
                            | ItemKind::Keyframes
                            | ItemKind::Const
                            | ItemKind::PureAlias
                            | ItemKind::Fn
                    )
                    && !reachable.contains(&sym.owner)
                {
                    calls.push(sym.owner);
                }
            }
            for stmt in body.stmts() {
                if let HirStmt::Control(Control::Spread(_), block) = *stmt
                    && let Some(name) = records::target(body, block)
                    && let Some(sym) = u.resolve(id.file, &name)
                    && !reachable.contains(&sym.owner)
                {
                    calls.push(sym.owner);
                }
            }
        }
    }
    for file in modules {
        let scope = i.scopes.get(&file).ok_or(INVALID)?;
        for name in scope.public_surface.keys() {
            if let Some(sym) = scope.resolve_public(name)
                && let Some(c) = i
                    .libraries
                    .get(&sym.package)
                    .and_then(|lib| lib.component(sym.owner))
            {
                public_names.insert(name.to_string(), c);
            }
        }
        let snap = i.snapshots.get(&file).ok_or(INVALID)?;
        let lib = i.libraries.get(&scope.package).ok_or(INVALID)?;
        for (id, h) in snap.items().items().iter() {
            let origin = OwnerId::new(file, h.key);
            all.push(origin);
            if h.key.kind == ItemKind::Skin {
                image.skins.insert(origin, count(image.skins.len())?);
            }
            if h.key.kind == ItemKind::Component
                && spec.entry == Some(file)
                && let Some(c) = lib.component(origin)
            {
                public_names.insert(c.name().to_owned(), c);
            }
            let context = role == BundleRole::App
                && matches!(
                    h.key.kind,
                    ItemKind::Context | ItemKind::State | ItemKind::Computed | ItemKind::Keymap
                );
            if context
                && h.key.kind != ItemKind::Keymap
                && !snap.hir().body(id).is_some_and(|b| {
                    b.block(b.root().fields)
                        .unwrap_or_default()
                        .iter()
                        .any(|s| matches!(s, HirStmt::Expr(_)))
                })
            {
                continue;
            }
            if !context
                && !reachable.contains(&origin)
                && !spec.files.contains_key(&file)
                && !(role == BundleRole::App
                    && h.visibility == Visibility::Public
                    && matches!(h.key.kind, ItemKind::Tokens | ItemKind::Theme))
            {
                continue;
            }
            match h.key.kind {
                ItemKind::Action | ItemKind::Extern | ItemKind::Bus => continue,
                ItemKind::Tokens => {
                    schemas.push(origin);
                    continue;
                }
                ItemKind::Theme => {
                    if role == BundleRole::App || spec.files.contains_key(&file) {
                        themes.push(origin);
                    }
                    continue;
                }
                ItemKind::ModOverride if role == BundleRole::Mod => {
                    patches.push(origin);
                    continue;
                }
                ItemKind::Skin
                | ItemKind::Component
                | ItemKind::Keyframes
                | ItemKind::Context
                | ItemKind::State
                | ItemKind::Computed
                | ItemKind::Keymap => {}
                ItemKind::Struct
                | ItemKind::Enum
                | ItemKind::Import
                | ItemKind::Reexport
                | ItemKind::Const
                | ItemKind::PureAlias
                | ItemKind::Directive
                | ItemKind::Fn
                | ItemKind::TypeAlias => continue,
                _ => return Err(INVALID),
            }
            image.owners.insert(origin, short(order.len())?);
            order.push((
                origin,
                if h.key.kind == ItemKind::Keymap {
                    snap.items().name(id).unwrap_or("keymap")
                } else {
                    snap.items().name(id).ok_or(INVALID)?
                },
                h.visibility == Visibility::Public,
            ));
        }
    }
    let Endpoints {
        parts,
        endpoint_names,
    } = component_endpoints(i, pkg)?;
    let packages = reached
        .iter()
        .map(|f| Ok(i.scopes.get(f).ok_or(INVALID)?.package))
        .collect::<Result<BTreeSet<_>>>()?;
    let mut resources = image.resources(i, &packages, &profile)?;
    for &owner in &all {
        if let Some((_, _, body)) = u.body(owner) {
            // The same Fluent placeable can be text or a rich inline. Bind the
            // catalog signature to the caller before encoding its DAG operands.
            for (_, expr) in body.exprs().iter() {
                let HirExpr::Call { callee, args } = *expr else {
                    continue;
                };
                if sema::body_path_string(body, callee).as_deref() != Some("t") {
                    continue;
                }
                let [HirArg::Value(k), rest @ ..] = args.get(body.args()).ok_or(INVALID)? else {
                    continue;
                };
                let Some(&HirArg::Named(_, inline)) = rest
                    .iter()
                    .find(|a| matches!(a, HirArg::Named(n,_) if body.text(*n)==Some("inline")))
                else {
                    continue;
                };
                let Some(key) = resolver
                    .eval_const_expr(owner, body, *k, &BTreeMap::new(), None)
                    .and_then(V::into_string)
                else {
                    continue;
                };
                let package = i.scopes.get(&owner.file).ok_or(INVALID)?.package;
                let Some(&index) = image.messages.get(&(package, key)) else {
                    continue;
                };
                let message = resources
                    .messages
                    .get_mut(usize::from(index))
                    .ok_or(INVALID)?;
                let mut fields = BTreeSet::new();
                if let Some(names) = i
                    .typed
                    .get(&owner)
                    .and_then(|t| t.message_fields.get(&inline.index()))
                {
                    fields.extend(names.iter().cloned());
                } else if let Some(HirExpr::Record(args)) =
                    body.exprs().get(sema::unwrap_group(body, inline))
                {
                    for arg in args.get(body.args()).ok_or(INVALID)? {
                        if let HirArg::Named(n, _) = *arg {
                            fields.insert(body.text(n).ok_or(INVALID)?.to_owned());
                        }
                    }
                }
                let values = message
                    .canonical
                    .variables
                    .difference(&fields)
                    .cloned()
                    .collect();
                if !message.bind_arguments(&values, &fields) {
                    return Err(INVALID);
                }
            }
            for attr in body.attrs().values() {
                if let HirAttr::Property(Some(key), value) = *attr
                    && body.text(key) == Some("text_style")
                    && let Some(HirExpr::Record(fields)) =
                        body.exprs().get(sema::unwrap_group(body, value))
                {
                    for arg in fields.get(body.args()).unwrap_or_default() {
                        if let HirArg::Named(k, e) = *arg
                            && body.text(k) == Some("lang")
                            && let Some(locale) = resolver
                                .eval_const_expr(owner, body, e, &BTreeMap::new(), None)
                                .and_then(V::into_string)
                        {
                            resources.locales.insert(locale);
                        }
                    }
                }
                if let HirAttr::Property(Some(key), value) = *attr
                    && body.text(key) == Some("lang")
                    && let Some(locale) = resolver
                        .eval_const_expr(owner, body, value, &BTreeMap::new(), None)
                        .and_then(V::into_string)
                {
                    resources.locales.insert(locale);
                }
            }
        }
    }
    for ((theme, schema), slots) in &lut.tokens {
        if schemas.contains(schema) && theme.is_none_or(|t| themes.contains(&t)) {
            for value in slots.values() {
                if let V::Record(fields) = value
                    && let Some(V::String(locale)) = fields.get("lang")
                {
                    resources.locales.insert(locale.clone());
                }
            }
        }
    }
    image.locales.clone_from(&resources.locales);

    // Phase 1: Register token schemas, host-schema metadata, external types, and declarations.
    image.prepare_tokens(i, pkg, &schemas, &themes, role, (&mut resolver, &all))?;

    let mut live = BTreeSet::new();
    let mut pending_ranks = Vec::new();
    for (&origin, &rank) in &image.ranks {
        if spec.files.contains_key(&origin.file)
            || mount_entries.contains_key(&origin)
            || image.row_entries.contains_key(&origin)
        {
            pending_ranks.push(rank);
        }
    }
    while let Some(rank) = pending_ranks.pop() {
        if live.insert(rank)
            && let Some(p) = image.projections.get(&rank)
        {
            pending_ranks.extend(p.calls.values().copied());
        }
    }
    let mut variants: BTreeMap<OwnerId, Vec<usize>> = BTreeMap::new();
    for ((origin, _, _, _), &rank) in &image.instances {
        if live.contains(&rank) {
            variants.entry(*origin).or_default().push(rank);
        }
    }
    let mut order = order
        .into_iter()
        .flat_map(|(origin, name, public)| {
            let is_generic = origin.local.kind == ItemKind::Component
                && u.body(origin)
                    .is_some_and(|(_, _, b)| !sema::resolve::extract_type_params(b).is_empty());
            let ranks = if let Some(vs) = variants.remove(&origin) {
                vs
            } else if is_generic {
                // Filter uninstantiated generic components out of `order`.
                Vec::new()
            } else {
                vec![image.ranks.get(&origin).copied().unwrap_or(usize::MAX)]
            };
            ranks
                .into_iter()
                .map(move |rank| (origin, name, public, rank))
        })
        .collect::<Vec<_>>();
    order.sort_by_key(|v| v.3);

    // Referenced constants/pure-aliases retain an owner index after projection but have no template.
    let mut constants = reachable
        .iter()
        .filter(|id| matches!(id.local.kind, ItemKind::Const | ItemKind::PureAlias))
        .filter_map(|id| image.ranks.get(id))
        .copied()
        .collect::<Vec<_>>();
    constants.sort_unstable();
    let mut constants = constants.into_iter().peekable();
    let mut templates = 0u16;
    let mut owner_count = 0u16;
    for (origin, _, _, rank) in &order {
        while constants.next_if(|c| c < rank).is_some() {
            owner_count = owner_count.checked_add(1).ok_or(CAP)?;
        }
        templates = templates.checked_add(1).ok_or(CAP)?;
        image.rank_ids.insert(*rank, owner_count);
        image.owners.entry(*origin).or_insert(owner_count);
        if image.projections.get(rank).is_none_or(|p| p.depth == 0) {
            image.owners.insert(*origin, owner_count);
        }
        owner_count = owner_count.checked_add(1).ok_or(CAP)?;
    }

    let mut globals = Vec::new();
    for (key, (origin, member, name, readonly, ty)) in std::mem::take(&mut image.externs) {
        let (size, align) =
            crate::model::wire_layout::wire_layout(&image.types, ty, 0).unwrap_or((0, 1));
        let hash = image.types.abi_hash(ty);
        let exported_table = readonly
            && member.is_none()
            && image
                .types
                .get(ty)
                .is_some_and(|n| n.kind == NominalTypeKind::KeyedTable)
            && i.scopes
                .get(&origin.file)
                .and_then(|scope| scope.resolve_public(&name))
                .is_some_and(|s| s.owner == origin);
        if role == BundleRole::Mod {
            // Host data is never part of a Mod bus. Only explicitly exported,
            // read-only tables may enter the sparse schema import tape.
            if exported_table && !spec.files.contains_key(&origin.file) {
                let b = short(image.imported_tokens.len())?;
                image.imported_tokens.push(tokens::ImportedToken {
                    path: key,
                    ty,
                    slot_type_tag: SLOT_TYPE_TAG_KEYED_TABLE,
                    type_abi_hash: hash,
                });
                image.globals.insert(
                    (origin, member),
                    Expr::new(
                        ty,
                        E::Load {
                            opcode: OP_LOAD_TOKEN,
                            a: 2,
                            b,
                        },
                    ),
                );
            }
            continue;
        }
        let flags = if exported_table {
            EXTERN_FLAG_EXPORTED_TABLE
        } else {
            0
        } | if readonly { EXTERN_FLAG_READONLY } else { 0 };
        let id = short(globals.len())?;
        let desc = ExternSlotDesc::new(0, hash, id.into(), size, align, flags);
        image.bus.externs.insert(key.clone(), desc);
        let root = Expr::new(
            ty,
            E::Load {
                opcode: OP_LOAD_EXTERN,
                a: id,
                b: 0,
            },
        );
        image.globals.insert((origin, member), root.clone());
        let dag_idx = count(image.dags.len())?;
        image.dags.push(Dag {
            owner: DagOwnerKind::AppComponent,
            owner_id: id,
            root,
        });
        image.binding_meta.push(BindingMeta {
            dag: dag_idx,
            style_prop: None,
            pkg,
        });
        globals.push((id, key, name, ty));
    }
    for id in image.owners.values_mut() {
        *id = id.checked_add(short(globals.len())?).ok_or(CAP)?;
    }
    for (&rank, id) in &mut image.rank_ids {
        *id = id.checked_add(short(globals.len())?).ok_or(CAP)?;
        image.owner_ranks.insert(*id, rank);
    }

    // Phase 2: Build all skin/keyframe/component/context/override owners and DAGs.
    let skin_count = count(
        order
            .iter()
            .filter(|(o, _, _, _)| o.local.kind == ItemKind::Skin)
            .count(),
    )?;
    let ns = skin_count
        + count(
            order
                .iter()
                .filter(|(id, _, _, _)| id.local.kind == ItemKind::Keyframes)
                .count(),
        )?;
    let contexts = count(
        order
            .iter()
            .filter(|(id, _, _, _)| {
                matches!(
                    id.local.kind,
                    ItemKind::Context | ItemKind::State | ItemKind::Computed | ItemKind::Keymap
                )
            })
            .count(),
    )?;
    let nc = u32::from(templates)
        .checked_sub(ns)
        .and_then(|n| n.checked_sub(contexts))
        .ok_or(INVALID)?;

    let mut built_skins = Vec::new();
    let mut built_templates = Vec::new();
    let mut built_contexts = Vec::new();

    for (origin, name, public, rank) in order {
        let (_, _, body) = u.body(origin).ok_or(INVALID)?;
        let skin = matches!(origin.local.kind, ItemKind::Skin | ItemKind::Keyframes);
        let kind = match (role, skin) {
            (BundleRole::App, false) => DagOwnerKind::AppComponent,
            (BundleRole::App, true) => DagOwnerKind::AppSkin,
            (BundleRole::Mod, true) => DagOwnerKind::ModSkin,
            _ => return Err(INVALID),
        };
        let id = *image.rank_ids.get(&rank).ok_or(INVALID)?;
        let (rec_depth, pruned_ifs) = image
            .projections
            .get(&rank)
            .map(|p| (p.depth, p.pruned_ifs.clone()))
            .unwrap_or_default();
        // Private helpers can forward parts but have no source-addressable Mod key.
        // Only disambiguate non-endpoint components that declare an exported part
        // AND collide with a public Mod endpoint name, leaving library components
        // and non-colliding debug origins untouched.
        let endpoint = endpoint_names.get(&origin);
        let name = endpoint.map_or(name, String::as_str);
        let private_collision = origin.local.kind == ItemKind::Component
            && endpoint.is_none()
            && body.parts().values().iter().any(|part| part.exported)
            && parts.keys().any(|(ep, _)| ep == name);
        let rom_name = if private_collision {
            format!("@private/{id}/{name}")
        } else if !skin && image.max_depths.contains_key(&origin) {
            format!("{name}#{rec_depth}")
        } else {
            name.to_owned()
        };
        let mut owner = Owner {
            id,
            origin,
            kind,
            body,
            defaults: None,
            image,
            resolver: &mut resolver,
            locals: BTreeMap::new(),
            bindings: Vec::new(),
            guards: Vec::new(),
            params: Vec::new(),
            records: Vec::new(),
            depth: rec_depth,
            style: Default::default(),
            pruned_ifs,
        };
        if matches!(
            origin.local.kind,
            ItemKind::Context | ItemKind::State | ItemKind::Computed | ItemKind::Keymap
        ) {
            owner.context(name)?;
            built_contexts.push(BuiltOwner {
                name: name.to_owned(),
                id: owner.id,
                rank,
                origin,
                kind: DagOwnerKind::AppComponent,
                bindings: owner.bindings,
                records: owner.records,
                params: Vec::new(),
                guards: Vec::new(),
            });
            continue;
        }
        owner.image.activate(origin, rank);
        if let Some((bindings, records)) = owner.image.staged.remove(&owner.id) {
            owner.bindings = bindings;
            owner.records = records;
        } else {
            let entries = mount_entries
                .get(&origin)
                .filter(|_| rec_depth == 0)
                .map_or(&[][..], Vec::as_slice);
            owner.build(name, entries, public)?;
        }
        let built = BuiltOwner {
            name: rom_name,
            id: owner.id,
            rank,
            origin,
            kind,
            bindings: owner.bindings,
            records: owner.records,
            params: owner.params,
            guards: owner.guards,
        };
        if skin {
            built_skins.push(built);
        } else {
            built_templates.push(built);
        }
    }

    let style_track_count = short(image.tracks.len() / ROM_MOTION_TRACK_LEN)?;
    admission.concurrent_anim_tracks = admission
        .concurrent_anim_tracks
        .checked_add(style_track_count)
        .ok_or(CAP)?;

    let built_overrides = if role == BundleRole::Mod {
        Some(image.build_overrides(i, &mut resolver, &patches, spec.mod_target, &mut admission)?)
    } else {
        None
    };

    if role == BundleRole::Mod {
        admission.offscreen_layers = admission
            .offscreen_layers
            .checked_add(image.mod_extra_offscreen)
            .and_then(|n| n.checked_add(image.mod_composite_offscreen))
            .ok_or(CAP)?;
        admission.max_blur_radius_dp = admission.max_blur_radius_dp.max(image.mod_max_blur);
    }

    image.select_pseudo_encoding()?;
    // Phase 3: Compact Mod imported token slots, prune unreferenced resources, and freeze types.
    if role == BundleRole::Mod {
        image.project_imported_slots(i, &themes)?;
    }
    let token_assets = image.collect_token_assets(i, lut, &schemas, &themes)?;
    image.prune_resources(i, pkg, &mut resources, &token_assets);
    let (font_bytes, texture_bytes) = resources.atlas_bytes().ok_or_else(|| {
        image.diagnostic = Some(CompilerDiagnostic::error(
            "W603",
            "fret.toml",
            None,
            "decoded assets exceed the ABI atlas byte limit",
        ));
        CAP
    })?;
    admission.font_atlas_bytes = font_bytes;
    admission.texture_atlas_bytes = texture_bytes;

    let encoded_types = match role {
        BundleRole::App => image.types.encode(role)?,
        BundleRole::Mod => {
            let mut roots = Vec::new();
            for dag in &image.dags {
                roots.extend(dag.root.preorder().map(|e| e.ty));
            }
            roots.extend(image.imported_tokens.iter().map(|s| s.ty));
            for skin in &built_skins {
                roots.extend(skin.params.iter().map(|&(_, ty)| ty));
            }
            for &(_, _, ty) in image.token_ids.values() {
                roots.push(ty);
            }
            image.types.encode_mod(roots)?
        }
    };
    image.encoded = Some(encoded_types);
    image.register_pool_tokens()?;

    // Encode sections in ABI string interning order.
    let schema_table = image.encode_type_and_schema_table(i, &schemas, role)?;
    let assets_section = emit::pools::resources(&resources, &mut image.strings)?;
    let font_count = count(resources.fonts.len())?;
    let token_table = image.encode_raw_tokens(i, lut, &schemas, &themes, role, font_count)?;

    // Collect static values in binding priority order.
    let metas = std::mem::take(&mut image.binding_meta);
    for meta in metas {
        let root_expr = image
            .dags
            .get(meta.dag as usize)
            .ok_or(INVALID)?
            .root
            .clone();
        if image.static_refs.contains_key(&meta.dag) {
            continue;
        }
        if meta.style_prop.as_deref() == Some("bg_image") {
            let reference = image.pools.bg_image(
                &root_expr,
                &image.types,
                &resources.assets,
                role,
                &profile,
            )?;
            if reference.0 != 0 {
                image.static_refs.insert(meta.dag, reference);
            }
        } else if let Some(prop) = meta
            .style_prop
            .as_deref()
            .filter(|name| *name == "text_style" || emit::pools::Metric::named(name).is_some())
        {
            image.metric_binding(meta.dag, prop, &root_expr, meta.pkg, role, font_count)?;
        } else {
            let reference = image.pools.binding(&root_expr, role, &profile)?;
            if reference.0 != 0 {
                image.static_refs.insert(meta.dag, reference);
            }
        }
    }

    // Collect metadata before consuming `built_skins`, `built_templates`, `built_contexts`, and `resources`.
    let mut export_parts = BTreeMap::new();
    if role == BundleRole::App {
        for (name, component) in public_names {
            for (part, &caps) in &component.contract.parts {
                export_parts.insert((name.clone(), part.clone()), caps);
            }
        }
    }
    let host_slots = if role == BundleRole::App {
        host_slots::entry_host_slots(&mut resolver, image, &built_templates, &public_mounts)
    } else {
        BTreeMap::new()
    };
    let mut node_sources = Vec::new();
    if role == BundleRole::App {
        for comp in &built_templates {
            for (record_idx, rec) in comp.records.iter().enumerate() {
                if matches!(rec.tag, Tag::Component | Tag::Node) {
                    node_sources.push(NodeSourceSite {
                        component: comp.name.clone(),
                        handle: rec.handle.clone(),
                        owner: comp.id,
                        record: count(record_idx)?,
                        origin: comp.origin,
                        node: rec.source_node,
                    });
                }
            }
        }
    }
    let mut global_sources = BTreeMap::new();
    if role == BundleRole::App {
        for ctx in &built_contexts {
            if matches!(ctx.origin.local.kind, ItemKind::State | ItemKind::Computed)
                && !ctx.bindings.is_empty()
            {
                let ctx_pkg = i.scopes.get(&ctx.origin.file).ok_or(INVALID)?.package;
                let pkg_name = &i.specs.get(&ctx_pkg).ok_or(INVALID)?.name;
                let path = i.paths.get(&ctx.origin.file).ok_or(INVALID)?;
                global_sources.insert(ctx.id, format!("{pkg_name}\0{path}"));
            }
        }
    }
    let mut projected_ranked: Vec<(usize, OwnerId)> = built_skins
        .iter()
        .chain(&built_templates)
        .map(|owner| (owner.rank, owner.origin))
        .collect();
    if role == BundleRole::Mod {
        for &patch in &patches {
            let rank = image.ranks.get(&patch).copied().unwrap_or(usize::MAX);
            projected_ranked.push((rank, patch));
        }
    }
    projected_ranked.sort_by_key(|&(rank, _)| rank);
    let projected_sources: Vec<OwnerId> = projected_ranked
        .into_iter()
        .map(|(_, origin)| origin)
        .collect();

    let mut material_map: BTreeMap<String, MaterialShaderMeta> = BTreeMap::new();
    for (shader_name, params_ty, origin, attach_id) in std::mem::take(&mut image.material_sites) {
        let (layout, params) =
            material_meta::reflect_material_params(i, &image.types, &image.origins, params_ty)?;
        match material_map.entry(shader_name.clone()) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(MaterialShaderMeta {
                    name: shader_name,
                    param_schema_hash: layout.param_schema_hash,
                    byte_size: layout.byte_size,
                    params,
                    sites: BTreeSet::from([(origin, attach_id)]),
                });
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                let existing = entry.get_mut();
                if existing.param_schema_hash != layout.param_schema_hash
                    || existing.byte_size != layout.byte_size
                    || existing.params != params
                {
                    return Err(INVALID);
                }
                existing.sites.insert((origin, attach_id));
            }
        }
    }
    let material_shaders: Vec<MaterialShaderMeta> = material_map.into_values().collect();
    let materials: BTreeMap<String, crate::MaterialAbi> = crate::collect_btree_map(
        image
            .bus
            .materials
            .iter()
            .map(|(name, &layout)| (name.clone(), layout.into())),
    );
    let mut asset_paths: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (pkg_id, path, _) in image.asset_entries.keys() {
        if let Some(pkg_spec) = i.specs.get(pkg_id) {
            asset_paths
                .entry(pkg_spec.root.clone())
                .or_default()
                .insert(path.clone());
        }
    }

    // Serialize SkinAndKeyframe section.
    let mut style = Vec::new();
    let mut tables = Vec::new();
    let lut_flag = if image.wide && skin_count != 0 {
        SKIN_AND_KEYFRAME_WIDE_LUT_BIT
    } else {
        0
    };
    words(&mut style, [ns, 0, 0, skin_count | lut_flag]);
    for skin in built_skins {
        let (_, _, body) = u.body(skin.origin).ok_or(INVALID)?;
        let owner = Owner {
            id: skin.id,
            origin: skin.origin,
            kind: skin.kind,
            body,
            defaults: None,
            image,
            resolver: &mut resolver,
            locals: BTreeMap::new(),
            bindings: skin.bindings,
            guards: skin.guards,
            params: skin.params,
            records: skin.records,
            depth: 0,
            style: Default::default(),
            pruned_ifs: HashMap::new(),
        };
        if skin.origin.local.kind == ItemKind::Skin {
            owner.table(lut.states.get(&skin.origin).ok_or(INVALID)?, &mut tables)?;
        }
        owner.write(&skin.name, &mut style)?;
    }
    style
        .get_mut(4..8)
        .ok_or(INVALID)?
        .copy_from_slice(&u32::from(style_track_count).to_le_bytes());
    style.append(&mut image.tracks);
    style
        .get_mut(8..12)
        .ok_or(INVALID)?
        .copy_from_slice(&count(image.frames.len())?.to_le_bytes());
    image
        .frames
        .sort_by(|a, b| a.0.cmp(&b.0).then(a.2.total_cmp(&b.2)).then(a.1.cmp(&b.1)));
    for (id, record, pos, emits) in std::mem::take(&mut image.frames) {
        halves(&mut style, [id, u16::from(emits)]);
        words(&mut style, [record, pos.to_bits()]);
    }
    style.extend(tables);

    // Serialize TemplateRom (App) or ModOverrides (Mod).
    let mut sections = vec![
        schema_table,
        assets_section,
        token_table,
        image.finish_metrics()?,
        section(SectionKind::SkinAndKeyframe, ns, style),
    ];
    sections.extend(std::mem::take(&mut image.pools.pools).finish()?);
    if role == BundleRole::App {
        image
            .attachments
            .link(&mut built_templates, &mut image.strings, &mut sections)?;
    }
    let template_features = built_templates
        .iter()
        .flat_map(|template| &template.records)
        .fold(0, |bits, record| {
            bits | match record.tag {
                Tag::StateScope if record.flags == ROM_STATE_SCOPE_SIBLING => {
                    ABI_FEAT_SIBLING_WATCH
                }
                Tag::FillSlot if !record.payload.is_empty() => ABI_FEAT_GUARDED_FILL,
                Tag::SlotHeadArg if !record.payload.is_empty() => ABI_FEAT_WIRED_SLOT,
                _ => 0,
            }
        });
    let (hash, version) = match role {
        BundleRole::App => {
            let mut template = Vec::new();
            words(
                &mut template,
                [
                    nc,
                    count(parts.len())?,
                    0,
                    (count(globals.len())? + contexts)
                        | if image.wide { TEMPLATE_WIDE_PSEUDO } else { 0 },
                ],
            );
            for comp in built_templates {
                let (_, _, body) = u.body(comp.origin).ok_or(INVALID)?;
                Owner {
                    id: comp.id,
                    origin: comp.origin,
                    kind: DagOwnerKind::AppComponent,
                    body,
                    defaults: None,
                    image,
                    resolver: &mut resolver,
                    locals: BTreeMap::new(),
                    bindings: comp.bindings,
                    guards: Vec::new(),
                    params: Vec::new(),
                    records: comp.records,
                    depth: 0,
                    style: Default::default(),
                    pruned_ifs: HashMap::new(),
                }
                .write(&comp.name, &mut template)?;
            }
            for ((name, part), caps) in parts {
                template.extend(blake3_64(name.as_bytes()).to_le_bytes());
                template.extend(blake3_64(part.as_bytes()).to_le_bytes());
                template.extend(caps.to_le_bytes());
                template.extend([0; 6]);
            }
            template
                .get_mut(8..12)
                .ok_or(INVALID)?
                .copy_from_slice(&count(image.survivors.len() / 24)?.to_le_bytes());
            template.append(&mut image.survivors);
            for (id, key, name, ty) in globals {
                halves(&mut template, [id, DagOwnerKind::AppComponent as u16]);
                words(&mut template, [image.strings.id(&key)?, 1, 1]);
                halves(&mut template, [Tag::Extern as u16, 1]);
                words(&mut template, [1, image.strings.id(&name)?, u32::MAX, 0, 0]);
                let binding_name = if image.types.get(ty).is_some_and(|nominal| nominal.adapter) {
                    "virtual_adapter"
                } else {
                    "extern"
                };
                words(&mut template, [image.strings.id(binding_name)?, id.into()]);
                let encoded = image.encoded.as_ref().ok_or(INVALID)?;
                let ty = encoded.id(ty).ok_or(INVALID)?;
                halves(&mut template, [id, ty]);
                words(&mut template, [0, 0]);
            }
            for ctx in built_contexts {
                let (_, _, body) = u.body(ctx.origin).ok_or(INVALID)?;
                Owner {
                    id: ctx.id,
                    origin: ctx.origin,
                    kind: DagOwnerKind::AppComponent,
                    body,
                    defaults: None,
                    image,
                    resolver: &mut resolver,
                    locals: BTreeMap::new(),
                    bindings: ctx.bindings,
                    guards: Vec::new(),
                    params: Vec::new(),
                    records: ctx.records,
                    depth: 0,
                    style: Default::default(),
                    pruned_ifs: HashMap::new(),
                }
                .write(&ctx.name, &mut template)?;
            }
            let (bus, hash) = host_bus::encode(&image.bus)?;
            sections.push(bus);
            sections.push(section(SectionKind::TemplateRom, nc, template));
            if !resources.messages.is_empty() {
                sections.push(emit::catalog::encode(
                    &resources.messages,
                    &mut image.strings,
                )?);
            }
            (hash, None)
        }
        BundleRole::Mod => {
            let target = manifest.mod_target.as_ref().ok_or(INVALID)?;
            admission.has_target_range = true;
            admission.target_min_semver = target.target_version.min;
            admission.target_max_excl_semver = target.target_version.max_excl;
            let overrides_section =
                image.finish_overrides(&mut resolver, built_overrides.ok_or(INVALID)?)?;
            sections.push(overrides_section);
            (
                crate::blake3_128_domain(crate::DOMAIN_PKGID, target.target.as_bytes(), &[]),
                Some(
                    spec.mod_target
                        .and_then(|id| i.specs.get(&id)?.manifest.as_ref())
                        .map_or(admission.target_min_semver, |m| m.version),
                ),
            )
        }
    };

    let types = image.encoded.take().ok_or(INVALID)?;
    let host_types = if role == BundleRole::App {
        image.types.host_types(&types, &image.bus.action_types)?
    } else {
        crate::HostTypes::default()
    };
    let dags = dag::encode(
        &image.dags,
        &types,
        role,
        profile.allow_mod_hdr_headroom,
        &mut |dag, failure| {
            if let Some((owner, id)) = dag.root.preorder().find_map(|node| node.site) {
                image.diagnostic = Some(CompilerDiagnostic::error(
                    "E611",
                    u.path(owner.file),
                    u.snapshot(owner.file)
                        .and_then(|snap| sema::checked_span(snap, owner, id)),
                    failure.to_string(),
                ));
            }
        },
    )?;
    dags.count_dynamic_slots(
        role,
        image
            .static_refs
            .keys()
            .chain(image.metric_refs.keys())
            .copied(),
        &mut admission,
    )?;
    let uses_hdr = image.token_uses_hdr || image.dags.iter().any(|d| expr_uses_hdr(&d.root));

    sections.push(container::admission(&admission));
    sections.push(emit::encode_strings(
        std::mem::take(&mut image.strings),
        &resources.locales,
        &dags,
    )?);
    if !dags.bytes.is_empty() {
        sections.push(section(
            SectionKind::FlatExprDag,
            count(image.dags.len())?,
            dags.bytes,
        ));
    }
    let (bytes, presentation_hash) = container::bundle(
        role,
        hash,
        sections,
        uses_hdr,
        template_features,
        version,
        &profile,
    )?;

    let icon_assets: Vec<_> = resources
        .assets
        .iter()
        .filter_map(|asset| match &asset.data {
            crate::model::resources::AssetData::Encoded(data) if asset.kind == 1 => {
                Some((asset.digest, data.clone()))
            }
            _ => None,
        })
        .collect();
    let mut assets = Vec::new();
    let mut atlas_references = Vec::new();
    if role == BundleRole::Mod {
        for asset in resources.assets {
            match asset.data {
                crate::model::resources::AssetData::Encoded(data) => {
                    assets.push((asset.kind, data))
                }
                crate::model::resources::AssetData::AtlasReference { .. } => {
                    atlas_references.push(asset.path);
                }
            }
        }
    }
    Ok(Product {
        bytes: bytes.into(),
        assets,
        atlas_references,
        host_schema_hash: hash,
        presentation_hash,
        admission,
        export_parts,
        exported_tokens: std::mem::take(&mut image.exported_tokens),
        materials,
        material_shaders,
        host_slots,
        host_types,
        node_sources,
        global_sources,
        projected_sources,
        emit_sources: std::mem::take(&mut image.emit_sources),
        row_templates,
        internal_row_entries: internal_row_entries.into_iter().collect(),
        asset_paths,
        icon_assets,
    })
}

#[test]
fn encode_rejects_failed_sema_before_building_an_image() {
    let mut inputs = Inputs::default();
    let diagnostic = CompilerDiagnostic::error("E205", "broken.fret", None, "invalid operand");
    let owner = OwnerId::new(
        crate::query::FileId::new(1),
        LocalDefId {
            kind: ItemKind::Fn,
            canonical_name: 1,
            disambiguator: 0,
        },
    );
    inputs.typed.insert(
        owner,
        std::sync::Arc::new(sema::expr::TypedBody {
            emission_error: Some(Box::new(diagnostic.clone())),
            ..Default::default()
        }),
    );
    // No snapshots or image tables are supplied. The original error must
    // return before even the first section can be constructed.
    assert!(
        matches!(encode(PackageId::new(1),&inputs,&ThemeSkinLut::default()),
        Err(QueryError::PackageLoad(errors)) if errors == [diagnostic])
    );
    inputs.typed.insert(
        owner,
        std::sync::Arc::new(sema::TypedBody {
            expr_types: vec![Some(sema::TypeId::ERROR)],
            ..Default::default()
        }),
    );
    assert!(matches!(
        encode(PackageId::new(1), &inputs, &ThemeSkinLut::default()),
        Err(QueryError::InconsistentValue)
    ));
    inputs.typed.clear();
    let mut table = sema::ModuleItemTable::default();
    table.consts.insert(
        owner,
        sema::ConstSummary {
            ty: sema::TypeId::ERROR,
            ..Default::default()
        },
    );
    inputs.tables.insert(owner.file, std::sync::Arc::new(table));
    assert!(matches!(
        encode(PackageId::new(1), &inputs, &ThemeSkinLut::default()),
        Err(QueryError::InconsistentValue)
    ));
}

#[test]
fn encode_rejects_imported_nominal_poison_without_diagnostics() {
    let package = PackageId::new(1);
    let owner = OwnerId::new(
        crate::query::FileId::new(1),
        LocalDefId {
            kind: ItemKind::Enum,
            canonical_name: 1,
            disambiguator: 0,
        },
    );
    let mut arena = sema::TypeArena::new();
    let (id, _) = arena.begin_nominal(
        sema::NominalOrigin::new(owner, package),
        vec![],
        sema::types::NominalKind::Enum,
        "Bad".into(),
    );
    arena.finish_nominal(id, vec![("A".into(), Some(sema::TypeId::ERROR))]);
    assert!(arena.contains_error());
    let mut table = sema::ModuleItemTable::default();
    table.types.import(&arena, id, &Default::default());
    assert!(table.types.contains_error());
    let mut inputs = Inputs::default();
    inputs.tables.insert(owner.file, std::sync::Arc::new(table));
    assert!(matches!(
        encode(package, &inputs, &ThemeSkinLut::default()),
        Err(QueryError::InconsistentValue)
    ));
}

struct Endpoints {
    parts: BTreeMap<(String, String), u16>,
    endpoint_names: BTreeMap<OwnerId, String>,
}

fn component_endpoints(i: &Inputs, pkg: PackageId) -> Result<Endpoints> {
    let spec = i.specs.get(&pkg).ok_or(INVALID)?;
    // Mirror override_target: only package entry and exported namespaces can
    // authorize an override. Local mount entries do not grant Mod access.
    let mut owners = Vec::new();
    for file in spec.entry.into_iter().chain(spec.exports.values().copied()) {
        let scope = i.scopes.get(&file).ok_or(INVALID)?;
        for binding in scope.public_surface.values() {
            crate::query::collect_binding_owners(binding, &mut owners);
        }
    }
    let mut public_components = BTreeMap::new();
    for owner in owners {
        let package = i.scopes.get(&owner.file).ok_or(INVALID)?.package;
        if let Some(component) = i
            .libraries
            .get(&package)
            .and_then(|lib| lib.component(owner))
        {
            public_components.insert(owner, component);
        }
    }
    let mut parts = BTreeMap::new();
    let mut counts = BTreeMap::new();
    for c in public_components.values() {
        for part in c.contract.parts.keys() {
            *counts.entry((c.name(), part)).or_insert(0usize) += 1;
        }
    }
    let mut endpoint_names = BTreeMap::new();
    for (origin, c) in public_components {
        let mut endpoint = c.name().to_owned();
        if c.contract
            .parts
            .keys()
            .any(|part| counts.get(&(c.name(), part)).is_some_and(|&n| n > 1))
        {
            let package = i.scopes.get(&origin.file).ok_or(INVALID)?.package;
            let spec = i.specs.get(&package).ok_or(INVALID)?;
            let rel = i
                .paths
                .get(&origin.file)
                .ok_or(INVALID)?
                .strip_prefix(&spec.root)
                .ok_or(INVALID)?
                .trim_start_matches('/');
            endpoint = format!("{}/{rel}::{}", spec.name, c.name());
        }
        endpoint_names.insert(origin, endpoint.clone());
        for (part, &caps) in &c.contract.parts {
            parts.insert((endpoint.clone(), part.clone()), caps);
        }
    }
    Ok(Endpoints {
        parts,
        endpoint_names,
    })
}
