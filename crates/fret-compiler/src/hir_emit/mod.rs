//! Freeze A projection from typed declarations into the v1 section encoders.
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

mod expression;
mod layouts;
mod metrics;
mod projection;
mod records;
mod resources;
mod tokens;

type InstanceKey = (OwnerId, sema::types::TypeSubst, NativeInputs, u16);

#[derive(Default)]
struct Layout {
    slot: u16,
    state: u16,
    depth: u16,
    pruned_ifs: HashMap<Block, bool>,
    annotations: Vec<(Handle<HirType>, u16)>,
    calls: BTreeMap<Handle<HirNode>, usize>,
    caller: Option<(usize, NodeId)>,
    reserved: u16,
    events: BTreeMap<String, Payload>,
    outputs: BTreeMap<String, BTreeMap<String, (u16, u16)>>,
}
type NativeInputs = BTreeMap<String, String>;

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
    origin: OwnerId,
    kind: DagOwnerKind,
    bindings: Vec<Binding>,
    records: Vec<records::Record>,
    params: Vec<(u16, u16)>,
    guards: Vec<u32>,
}

#[derive(Default)]
struct Image {
    profile: MountProfile,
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
    strings: Strings,
    types: Types,
    encoded: Option<crate::model::types::EncodedTypes>,
    layouts: BTreeMap<(OwnerId, ExprId), u16>,
    instances: BTreeMap<InstanceKey, usize>,
    projections: BTreeMap<usize, Layout>,
    rank_ids: BTreeMap<usize, u16>,
    owner_ranks: BTreeMap<u16, usize>,
    next_rank: usize,
    controllers: BTreeMap<OwnerId, String>,
    ranks: BTreeMap<OwnerId, usize>,

    staged: BTreeMap<u16, (Vec<Binding>, Vec<records::Record>)>,
    compiling: BTreeSet<u16>,

    origins: BTreeMap<u16, OwnerId>,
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
    frames: Vec<(u16, u32, f32)>,

    next_slot: u16,
    next_state: u16,
    survivors: Vec<u8>,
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
    resolver: &'a mut HirResolver<'u>,
    locals: BTreeMap<String, Expr>,
    bindings: Vec<Binding>,
    guards: Vec<u32>,
    params: Vec<(u16, u16)>,
    records: Vec<records::Record>,
    depth: u16,
    pruned_ifs: HashMap<Block, bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Product {
    pub bytes: std::sync::Arc<[u8]>,
    pub assets: Vec<(u8, Vec<u8>)>,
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
    lut: &ThemeSkinLut,
) -> std::result::Result<Product, QueryError> {
    let diagnostics: Vec<_> = i
        .libraries
        .values()
        .flat_map(|lib| &lib.diagnostics)
        .filter(|d| d.severity == crate::Severity::Error)
        .cloned()
        .collect();
    if !diagnostics.is_empty() {
        return Err(QueryError::PackageLoad(diagnostics));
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
    bundle(pkg, i, lut).map_err(error)
}

fn bundle(pkg: PackageId, i: &Inputs, lut: &ThemeSkinLut) -> Result<Product> {
    let spec = i.specs.get(&pkg).ok_or(INVALID)?;
    let manifest = spec.manifest.as_ref().ok_or(INVALID)?;
    let role = spec.role.bundle_role().ok_or(INVALID)?;
    let profile = i.mount_profile;
    let u = i.universe();
    let mut resolver = HirResolver::new(&u);
    let mut image = Image {
        profile,
        ..Image::default()
    };
    let mut admission = StaticAdmissionSummary {
        pkg_semver: manifest.version,
        ..Default::default()
    };
    let mut order = Vec::new();
    let mut all = Vec::new();

    let mut schemas = Vec::new();
    let mut themes = Vec::new();
    let mut patches = Vec::new();
    let mut pending = vec![(spec.entry.ok_or(INVALID)?, false)];
    let mut reached = BTreeSet::new();
    let mut public_components = BTreeMap::new();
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
        if role == BundleRole::App {
            for (id, h) in snap.items().items().iter() {
                let origin = OwnerId::new(file, h.key);
                if let Some(b) = snap.hir().body(id) {
                    for name in projection::row_names(b) {
                        if let Some(sym) = u.resolve(file, &name)
                            && sym.kind == ItemKind::Component
                            && let Some((_, _, body)) = u.body(sym.owner)
                            && sema::resolve::extract_type_params(body).is_empty()
                        {
                            calls.push(sym.owner);
                            let entry = if spec.entry == Some(origin.file) {
                                name
                            } else {
                                let pkg_name = &i.specs.get(&sym.package).ok_or(INVALID)?.name;
                                format!("{pkg_name}::{}", sym.name)
                            };
                            image.row_entries.entry(sym.owner).or_insert(entry);
                        }
                    }
                }
            }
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
            for (expr, _) in body.exprs().iter() {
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
                public_components.insert(name.as_str(), c);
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
                public_components.insert(c.name(), c);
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
                    themes.push(origin);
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
                snap.items().name(id).ok_or(INVALID)?,
                h.visibility == Visibility::Public,
            ));
        }
    }
    let mut parts = BTreeMap::new();
    for c in public_components.into_values() {
        for (part, &caps) in &c.contract.parts {
            parts.insert((c.name().to_owned(), part.clone()), caps);
        }
    }
    let packages = reached
        .iter()
        .map(|f| Ok(i.scopes.get(f).ok_or(INVALID)?.package))
        .collect::<Result<BTreeSet<_>>>()?;
    let mut resources = image.resources(i, &packages, &profile)?;
    image.locales.clone_from(&resources.locales);

    // Phase 1: Register token schemas, host-schema metadata, external types, and declarations.
    image.prepare_tokens(i, pkg, &schemas, &themes, role, (&mut resolver, &all))?;

    let mut live = BTreeSet::new();
    let mut pending_ranks = Vec::new();
    for (&origin, &rank) in &image.ranks {
        if spec.files.contains_key(&origin.file) || image.row_entries.contains_key(&origin) {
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
        let flags = match image.types.taint(ty) {
            crate::model::Taint::OuterSecret => EXTERN_FLAG_IS_OUTER_SECRET,
            crate::model::Taint::ContainsSecret => EXTERN_FLAG_CONTAINS_SECRET,
            crate::model::Taint::Public => 0,
        };
        let id = short(globals.len())?;
        let desc = ExternSlotDesc {
            key_hash: 0,
            type_layout_hash: hash,
            slot_id: id.into(),
            byte_size: size,
            byte_align: align,
            flags: flags | if readonly { EXTERN_FLAG_READONLY } else { 0 },
            secret_mask_table_offset: 0,
        };
        image.bus.externs.insert(key.clone(), desc);
        let root = Expr {
            ty,
            kind: E::Load {
                opcode: OP_LOAD_EXTERN,
                a: id,
                b: 0,
            },
        };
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
        let rom_name = if !skin && image.max_depths.contains_key(&origin) {
            format!("{name}#{rec_depth}")
        } else {
            name.to_owned()
        };
        let mut owner = Owner {
            id,
            origin,
            kind,
            body,
            image: &mut image,
            resolver: &mut resolver,
            locals: BTreeMap::new(),
            bindings: Vec::new(),
            guards: Vec::new(),
            params: Vec::new(),
            records: Vec::new(),
            depth: rec_depth,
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
            owner.build(
                name,
                spec.entry == Some(origin.file) && !skin && rec_depth == 0,
                public && rec_depth == 0,
            )?;
        }
        let built = BuiltOwner {
            name: rom_name,
            id: owner.id,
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

    // Phase 3: Compact Mod imported token slots, prune unreferenced resources, and freeze types.
    if role == BundleRole::Mod {
        image.project_imported_slots(i, &themes)?;
    }
    let token_assets = image.collect_token_assets(i, lut, &schemas, &themes)?;
    image.prune_resources(i, pkg, &mut resources, &token_assets);
    let (font_bytes, texture_bytes) = resources.atlas_bytes().ok_or(CAP)?;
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

    // Phase 4: Encode sections in exact legacy `emit.rs` string-interning order!
    let schema_table = image.encode_type_and_schema_table(i, &schemas)?;
    let assets_section = emit::pools::resources(&resources, &mut image.strings)?;
    let font_count = count(resources.fonts.len())?;
    let token_table = image.encode_raw_tokens(i, lut, &schemas, &themes, role, font_count)?;

    // Gather static value pools matching `emit/pools.rs::Pools::binding` priority & short-circuiting.
    let metas = std::mem::take(&mut image.binding_meta);
    for meta in metas {
        let root_expr = image
            .dags
            .get(meta.dag as usize)
            .ok_or(INVALID)?
            .root
            .clone();
        let pooled = if meta.style_prop.as_deref() == Some("bg_image") {
            let reference = image.pools.bg_image(
                meta.dag,
                &root_expr,
                &image.types,
                &resources.assets,
                role,
                &profile,
            )?;
            if reference.0 != 0 {
                image.static_refs.insert(meta.dag, reference);
                true
            } else {
                false
            }
        } else if let Some(prop) = meta
            .style_prop
            .as_deref()
            .filter(|name| *name == "text_style" || emit::pools::Metric::named(name).is_some())
        {
            image.metric_binding(meta.dag, prop, &root_expr, meta.pkg, role, font_count)?
        } else {
            let reference = image.pools.binding(meta.dag, &root_expr, role, &profile)?;
            if reference.0 != 0 {
                image.static_refs.insert(meta.dag, reference);
                true
            } else {
                false
            }
        };
        if !pooled {
            emit::pools::count_dynamic_slots(&root_expr, &mut admission);
        }
    }

    // Serialize SkinAndKeyframe section.
    let mut style = Vec::new();
    let mut tables = Vec::new();
    words(&mut style, [ns, 0, 0, skin_count]);
    for skin in built_skins {
        let (_, _, body) = u.body(skin.origin).ok_or(INVALID)?;
        let owner = Owner {
            id: skin.id,
            origin: skin.origin,
            kind: skin.kind,
            body,
            image: &mut image,
            resolver: &mut resolver,
            locals: BTreeMap::new(),
            bindings: skin.bindings,
            guards: skin.guards,
            params: skin.params,
            records: skin.records,
            depth: 0,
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
    for (id, record, pos) in std::mem::take(&mut image.frames) {
        halves(&mut style, [id, 0]);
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
    sections.extend(
        std::mem::take(&mut image.pools.pools)
            .finish()?
            .into_iter()
            .filter(|s| s.kind != SectionKind::TextMetricsPool),
    );
    let (hash, version) = match role {
        BundleRole::App => {
            let mut template = Vec::new();
            words(
                &mut template,
                [nc, count(parts.len())?, 0, count(globals.len())? + contexts],
            );
            for comp in built_templates {
                let (_, _, body) = u.body(comp.origin).ok_or(INVALID)?;
                Owner {
                    id: comp.id,
                    origin: comp.origin,
                    kind: DagOwnerKind::AppComponent,
                    body,
                    image: &mut image,
                    resolver: &mut resolver,
                    locals: BTreeMap::new(),
                    bindings: comp.bindings,
                    guards: Vec::new(),
                    params: Vec::new(),
                    records: comp.records,
                    depth: 0,
                    pruned_ifs: HashMap::new(),
                }
                .write(&comp.name, &mut template)?;
            }
            for ((name, part), caps) in parts {
                template.extend(blake3_64(name.as_bytes()).to_le_bytes());
                template.extend(blake3_64(part.as_bytes()).to_le_bytes());
                template.push(caps);
                template.extend([0; 7]);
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
                words(
                    &mut template,
                    [u32::from(encoded.taint(ty).ok_or(INVALID)?), 0],
                );
            }
            for ctx in built_contexts {
                let (_, _, body) = u.body(ctx.origin).ok_or(INVALID)?;
                Owner {
                    id: ctx.id,
                    origin: ctx.origin,
                    kind: DagOwnerKind::AppComponent,
                    body,
                    image: &mut image,
                    resolver: &mut resolver,
                    locals: BTreeMap::new(),
                    bindings: ctx.bindings,
                    guards: Vec::new(),
                    params: Vec::new(),
                    records: ctx.records,
                    depth: 0,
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
    let dags = dag::encode(&image.dags, &types, role, profile.allow_mod_hdr_headroom)?;
    let uses_hdr = image.token_uses_hdr || image.dags.iter().any(|d| expr_uses_hdr(&d.root));

    sections.push(container::admission(&admission));
    sections.push(emit::encode_strings(
        image.strings,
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
    let (bytes, _) = container::bundle(role, hash, sections, uses_hdr, version, &profile)?;
    let mut assets = Vec::new();
    if role == BundleRole::Mod {
        for asset in resources.assets {
            let crate::model::resources::AssetData::Encoded(data) = asset.data else {
                return Err(INVALID);
            };
            assets.push((asset.kind, data));
        }
    }
    Ok(Product {
        bytes: bytes.into(),
        assets,
    })
}
