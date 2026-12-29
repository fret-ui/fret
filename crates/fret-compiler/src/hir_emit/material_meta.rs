//! Pure-HIR custom shader (`@material`) parameter reflection for App, Mod, and Library packages.
use super::*;
use crate::{
    MaterialShaderParam, MaterialShaderParamType, MaterialShaderRef, MaterialShaderSite,
    model::types::{base, optional},
};

/// Maps an interned ABI type ID to its host-facing shader reflection parameter type.
pub(crate) fn parameter_type(types: &Types, ty: u16) -> MaterialShaderParamType {
    use MaterialShaderParamType::*;
    let ty = base(ty);
    match ty {
        TY_BOOL_ID => Bool,
        TY_INT_ID => Int,
        TY_U64_ID => U64,
        TY_NUMBER_ID => Number,
        TY_RATIO_ID => Ratio,
        TY_RATIO_SCALE_ID => RatioScale,
        TY_LENGTH_ID => Length,
        TY_ANGLE_ID => Angle,
        TY_DURATION_ID => Duration,
        TY_COLOR_ID => Color,
        TY_ASSET_IMAGE_ID => Image,
        _ => match types
            .get(ty)
            .filter(|shape| {
                matches!(shape.kind, NominalTypeKind::Tuple | NominalTypeKind::Struct)
                    && shape
                        .members
                        .iter()
                        .all(|(_, lane)| matches!(*lane, TY_NUMBER_ID | TY_INT_ID | TY_RATIO_ID))
            })
            .map(|shape| shape.members.len())
        {
            Some(2) => Vec2,
            Some(3) => Vec3,
            Some(4) => Vec4,
            _ => Other(types.type_label(ty)),
        },
    }
}

/// Computes `(MaterialParamLayout, Vec<MaterialShaderParam>)` for a non-null record type.
pub(crate) fn reflect_material_params(
    i: &Inputs,
    types: &Types,
    origins: &BTreeMap<u16, OwnerId>,
    params_ty: Option<u16>,
) -> Result<(MaterialParamLayout, Vec<MaterialShaderParam>)> {
    let Some(ty) = params_ty else {
        return Ok((
            MaterialParamLayout {
                material_name_hash: 0,
                param_schema_hash: 0,
                byte_size: 0,
                flags: 0,
            },
            Vec::new(),
        ));
    };
    if optional(ty) {
        return Err(INVALID);
    }
    let Some(record) = types
        .get(ty)
        .filter(|r| r.kind == NominalTypeKind::Struct && !r.adapter)
    else {
        return Err(INVALID);
    };
    let byte_size = crate::model::wire_layout::wire_layout(types, ty, 0)
        .and_then(|(size, _)| size.checked_next_multiple_of(16))
        .filter(|&size| size <= MAX_MATERIAL_PARAM_BYTES)
        .ok_or(LoadError::ModPolicyOrBoundsViolation)?;
    let struct_summary = origins
        .get(&base(ty))
        .and_then(|owner| i.tables.get(&owner.file).and_then(|t| t.structs.get(owner)));
    let mut fields: Vec<MaterialShaderParam> = record
        .members
        .iter()
        .map(|(name, field_ty)| MaterialShaderParam {
            name: name.clone(),
            ty: parameter_type(types, *field_ty),
            wire_type: types.wire_type_label(*field_ty),
            nullable: optional(*field_ty),
            has_default: struct_summary.is_some_and(|s| {
                s.fields
                    .iter()
                    .find(|f| f.name == *name)
                    .is_some_and(|f| f.has_default)
            }),
        })
        .collect();
    fields.sort_unstable_by(|left, right| left.name.cmp(&right.name));
    Ok((
        MaterialParamLayout {
            material_name_hash: 0,
            param_schema_hash: types.abi_hash(ty),
            byte_size,
            flags: 0,
        },
        fields,
    ))
}

/// Collects checked `@material` shader references across all active modules of a Library package
/// (which skips binary ROM emission).
pub(crate) fn collect_library_material_shaders(
    i: &Inputs,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) -> Vec<MaterialShaderRef> {
    let u = i.universe();
    let mut resolver = HirResolver::new(&u);
    let mut image = Image::default();
    let mut shaders: BTreeMap<String, MaterialShaderRef> = BTreeMap::new();

    for (&file, snap) in &i.snapshots {
        let Some(path) = i.paths.get(&file) else {
            continue;
        };
        for (item_id, header) in snap.items().items().iter() {
            if header.import.is_some() {
                continue;
            }
            let Some(body) = snap.hir().body(item_id) else {
                continue;
            };
            let owner = OwnerId::new(file, header.key);
            let generic_params: BTreeSet<String> = sema::resolve::extract_type_params(body)
                .into_iter()
                .collect();
            let mut local_types: BTreeMap<String, sema::TypeId> = BTreeMap::new();
            let empty_subst = BTreeMap::new();
            for p in body.params().values() {
                if let (Some(name), Some(ty_h)) = (body.text(p.name), p.ty)
                    && let Ok(tid) = resolver.resolve_hir_type(owner, body, ty_h, &empty_subst)
                {
                    local_types.insert(name.to_owned(), tid);
                }
            }
            for stmt in body.stmts() {
                if let HirStmt::Declare(
                    Declaration::Let
                    | Declaration::State
                    | Declaration::Computed
                    | Declaration::Output,
                    block,
                ) = *stmt
                    && let Some(stmts) = body.block(block)
                    && let Some(name) = records::target(body, block)
                    && let Some(ty_h) = stmts.iter().find_map(|s| match *s {
                        HirStmt::Type(t) => Some(t),
                        _ => None,
                    })
                    && let Ok(tid) = resolver.resolve_hir_type(owner, body, ty_h, &empty_subst)
                {
                    local_types.insert(name, tid);
                }
            }

            for (attach_id, attach) in body.attachments().iter() {
                if attach.kind != AttachmentKind::Directive(fret_syntax::BuiltinDirective::Material)
                {
                    continue;
                }
                let Some(args) = attach.args.get(body.args()) else {
                    continue;
                };
                let mut names = BTreeSet::new();
                let mut params_expr = None;
                for &arg in args {
                    match arg {
                        HirArg::Value(e) => {
                            collect_const_strings(&mut resolver, owner, body, e, &mut names);
                        }
                        HirArg::Named(k, e) if body.text(k) == Some("params") => {
                            params_expr = Some(e);
                        }
                        _ => {}
                    }
                }
                if names.is_empty() {
                    continue;
                }
                let params_ty = if let Some(expr) = params_expr {
                    let Some(ty) = infer_library_params_ty(
                        i,
                        &mut resolver,
                        &mut image,
                        owner,
                        body,
                        expr,
                        &generic_params,
                        &local_types,
                    ) else {
                        continue;
                    };
                    Some(ty)
                } else {
                    None
                };
                let Ok((layout, fields)) =
                    reflect_material_params(i, &image.types, &image.origins, params_ty)
                else {
                    continue;
                };
                let Some(span) = sema::checked_span(snap, owner, attach_id) else {
                    continue;
                };
                let site = MaterialShaderSite {
                    path: path.clone(),
                    span,
                };
                for name in names {
                    shaders
                        .entry(name.clone())
                        .and_modify(|existing| {
                            if existing.param_schema_hash == layout.param_schema_hash
                                && existing.byte_size == layout.byte_size
                                && existing.params == fields
                            {
                                existing.sites.insert(site.clone());
                            } else {
                                diagnostics.push(CompilerDiagnostic::error(
                                    "E205",
                                    site.path.clone(),
                                    Some(site.span),
                                    format!(
                                        "material `{name}` uses incompatible parameter signatures"
                                    ),
                                ));
                            }
                        })
                        .or_insert_with(|| MaterialShaderRef {
                            name,
                            param_schema_hash: layout.param_schema_hash,
                            byte_size: layout.byte_size,
                            params: fields.clone(),
                            sites: BTreeSet::from([site.clone()]),
                        });
                }
            }
        }
    }
    shaders.into_values().collect()
}

fn collect_const_strings(
    resolver: &mut HirResolver<'_>,
    owner: OwnerId,
    body: &BodyHir,
    expr: ExprId,
    out: &mut BTreeSet<String>,
) {
    let mut pending = vec![expr];
    while let Some(expr) = pending.pop() {
        let expr = sema::unwrap_group(body, expr);
        if let Some(HirExpr::Ternary {
            then_expr,
            else_expr,
            ..
        }) = body.exprs().get(expr)
        {
            pending.extend([*else_expr, *then_expr]);
            continue;
        }
        if let Some(s) = resolver
            .eval_const_expr(owner, body, expr, &BTreeMap::new(), None)
            .and_then(V::into_string)
            && !s.is_empty()
        {
            out.insert(s);
        }
    }
}
#[allow(clippy::too_many_arguments)]
fn infer_library_params_ty(
    i: &Inputs,
    resolver: &mut HirResolver<'_>,
    image: &mut Image,
    owner: OwnerId,
    body: &BodyHir,
    expr: ExprId,
    generic_params: &BTreeSet<String>,
    local_types: &BTreeMap<String, sema::TypeId>,
) -> Option<u16> {
    enum Task {
        Visit(ExprId),
        Binary(BinaryOp),
        Tuple(usize),
        Record(Vec<String>),
    }
    let project_struct = |resolver: &mut HirResolver<'_>, image: &mut Image, callee| {
        let path = sema::body_path_string(body, callee)?;
        let sym = resolver.universe.resolve(owner.file, &path)?;
        if sym.kind != ItemKind::Struct {
            return None;
        }
        let type_args = sema::path_type_args(body, callee);
        let empty = BTreeMap::new();
        let resolved_args = type_args
            .into_iter()
            .map(|t| resolver.resolve_hir_type(owner, body, t, &empty).ok())
            .collect::<Option<Vec<_>>>()?;
        let id = resolver.resolve_nominal_decl(&sym, &resolved_args).ok()?;
        if contains_generic_param(&resolver.types, id, generic_params) {
            return None;
        }
        image.project(i, &resolver.types, id, 0).ok()
    };
    let root = sema::unwrap_group(body, expr);
    if let HirExpr::Call { callee, .. } = body.exprs().get(root)? {
        return project_struct(resolver, image, *callee);
    }
    let mut pending = vec![Task::Visit(root)];
    let mut values = Vec::<Option<u16>>::new();
    while let Some(task) = pending.pop() {
        let expr = match task {
            Task::Visit(e) => sema::unwrap_group(body, e),
            Task::Binary(op) => {
                let rt = values.pop()?;
                let lt = values.pop()?;
                values.push(match op {
                    BinaryOp::Equal
                    | BinaryOp::NotEqual
                    | BinaryOp::Less
                    | BinaryOp::LessEqual
                    | BinaryOp::Greater
                    | BinaryOp::GreaterEqual
                    | BinaryOp::And
                    | BinaryOp::Or => Some(TY_BOOL_ID),
                    _ => match (lt, rt) {
                        (Some(TY_NUMBER_ID), _) | (_, Some(TY_NUMBER_ID)) => Some(TY_NUMBER_ID),
                        (Some(l), _) => Some(l),
                        (None, r) => r,
                    },
                });
                continue;
            }
            Task::Tuple(n) => {
                let elems = values.drain(values.len() - n..).collect::<Option<Vec<_>>>();
                values.push(elems.and_then(|v| image.types.tuple(v).ok()));
                continue;
            }
            Task::Record(names) => {
                let fields = values
                    .drain(values.len() - names.len()..)
                    .collect::<Option<Vec<_>>>();
                values.push(fields.and_then(|v| {
                    let mut fields: Vec<_> = names.into_iter().zip(v).collect();
                    fields.sort_by(|a, b| a.0.cmp(&b.0));
                    image.types.anonymous(NominalTypeKind::Struct, fields).ok()
                }));
                continue;
            }
        };
        match *body.exprs().get(expr)? {
            HirExpr::Unary {
                op: UnaryOp::Negate,
                expr,
            } => {
                pending.push(Task::Visit(expr));
                continue;
            }
            HirExpr::Unary {
                op: UnaryOp::Not, ..
            } => {
                values.push(Some(TY_BOOL_ID));
                continue;
            }
            HirExpr::Binary { op, lhs, rhs } => {
                pending.extend([Task::Binary(op), Task::Visit(rhs), Task::Visit(lhs)]);
                continue;
            }
            HirExpr::Tuple(args) => {
                let args = args.get(body.args())?;
                pending.push(Task::Tuple(args.len()));
                for &arg in args.iter().rev() {
                    let HirArg::Value(v) = arg else { return None };
                    pending.push(Task::Visit(v));
                }
                continue;
            }
            HirExpr::Record(args) => {
                let mut names = Vec::new();
                let mut children = Vec::new();
                for &arg in args.get(body.args())? {
                    let HirArg::Named(k, v) = arg else {
                        return None;
                    };
                    names.push(body.text(k)?.to_owned());
                    children.push(Task::Visit(v));
                }
                pending.push(Task::Record(names));
                pending.extend(children.into_iter().rev());
                continue;
            }
            _ => {}
        }
        values.push((|| {
            match body.exprs().get(expr)? {
                HirExpr::Literal(lit) => match lit {
                    Literal::Bool(_) => return Some(TY_BOOL_ID),
                    Literal::Int(_) => return Some(TY_INT_ID),
                    Literal::U64(_) => return Some(TY_U64_ID),
                    Literal::Float(_) => return Some(TY_NUMBER_ID),
                    Literal::Color(_) => return Some(TY_COLOR_ID),
                    Literal::Str(_) | Literal::RawStr(_) => return Some(TY_STRING_ID),
                    Literal::Length(k) => {
                        let raw = body.text(*k)?;
                        let (_, unit) = sema::split_numeric(raw)?;
                        return Some(match unit {
                            "ms" | "s" => TY_DURATION_ID,
                            "deg" | "rad" | "turn" => TY_ANGLE_ID,
                            "%" => TY_RATIO_ID,
                            "x" => TY_RATIO_SCALE_ID,
                            _ => TY_LENGTH_ID,
                        });
                    }
                    Literal::Null => {}
                },
                HirExpr::Ident(sym) => {
                    if let Some(name) = body.text(*sym) {
                        if let Some(&tid) = local_types.get(name) {
                            if contains_generic_param(&resolver.types, tid, generic_params) {
                                return None;
                            }
                            return image.project(i, &resolver.types, tid, 0).ok();
                        }
                        if let Some(resolved) = resolver.universe.resolve(owner.file, name)
                            && resolved.kind == ItemKind::Const
                            && let Some(c) = i
                                .tables
                                .get(&resolved.owner.file)
                                .and_then(|t| t.consts.get(&resolved.owner))
                            && let Some(tid) =
                                resolve_type_label(resolver, resolved.owner.file, &c.ty_label, 0)
                            && !contains_generic_param(&resolver.types, tid, generic_params)
                        {
                            return image.project(i, &resolver.types, tid, 0).ok();
                        }
                    }
                }
                HirExpr::TokenRef(segs, ns_len) => {
                    if let Some(parts) = segs.get(body.names())
                        && let Some(split) = usize::from(*ns_len).checked_add(1)
                        && let Some((head, tail)) = parts.split_at_checked(split)
                    {
                        let schema_path: String = head
                            .iter()
                            .filter_map(|&s| body.text(s))
                            .collect::<Vec<_>>()
                            .join("::");
                        let slot_key: String = tail
                            .iter()
                            .filter_map(|&s| body.text(s))
                            .map(sema::token_key_segment)
                            .collect();
                        if let Some(sym) = resolver.universe.resolve(owner.file, &schema_path)
                            && sym.kind == ItemKind::Tokens
                            && let Some(slot) = i
                                .tables
                                .get(&sym.owner.file)
                                .and_then(|t| t.tokens.get(&sym.owner))
                                .and_then(|s| s.slots.get(&slot_key))
                            && let Some(tid) =
                                resolve_type_label(resolver, sym.owner.file, &slot.ty_label, 0)
                            && !contains_generic_param(&resolver.types, tid, generic_params)
                        {
                            return image.project(i, &resolver.types, tid, 0).ok();
                        }
                    }
                    if let Some(val) =
                        resolver.eval_const_expr(owner, body, expr, &BTreeMap::new(), None)
                    {
                        match val {
                            V::Bool(_) => return Some(TY_BOOL_ID),
                            V::Int(_) => return Some(TY_INT_ID),
                            V::U64(_) => return Some(TY_U64_ID),
                            V::FloatBits(_) => return Some(TY_NUMBER_ID),
                            V::Color(_) | V::LinearColor(_) => return Some(TY_COLOR_ID),
                            V::String(_) => return Some(TY_STRING_ID),
                            V::Length { unit_tag, .. } => {
                                return Some(if unit_tag == sema::types::LENGTH_UNIT_PERCENT {
                                    TY_RATIO_ID
                                } else {
                                    TY_LENGTH_ID
                                });
                            }
                            _ => {}
                        }
                    }
                }
                HirExpr::Call { callee, .. } => {
                    if let Some(path) = sema::body_path_string(body, *callee) {
                        match path.as_str() {
                            "image" => return Some(TY_ASSET_IMAGE_ID),
                            "rgb" | "rgba" | "hsl" | "hsla" | "oklch" | "oklcha" | "mix"
                            | "with_alpha" => {
                                return Some(TY_COLOR_ID);
                            }
                            _ => {
                                if let Some(ty) = project_struct(resolver, image, *callee) {
                                    return Some(ty);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            let label = i
                .typed
                .get(&owner)
                .and_then(|t| t.expr_type_labels.get(expr.index()))
                .and_then(Option::as_deref)?;
            if generic_params.contains(label) {
                return None;
            }
            let tid = resolve_type_label(resolver, owner.file, label, 0)?;
            if contains_generic_param(&resolver.types, tid, generic_params) {
                return None;
            }
            image.project(i, &resolver.types, tid, 0).ok()
        })());
    }
    values.pop()?
}

fn resolve_type_label(
    resolver: &mut HirResolver<'_>,
    file: crate::query::FileId,
    label: &str,
    depth: u8,
) -> Option<sema::TypeId> {
    let mut label = label;
    let mut wrappers = Vec::new();
    loop {
        if wrappers.len() + usize::from(depth) >= 32 {
            return None;
        }
        if let Some(inner) = label.strip_suffix('?') {
            wrappers.push(true);
            label = inner;
        } else if let Some(inner) = label
            .strip_prefix("List<")
            .and_then(|s| s.strip_suffix('>'))
        {
            wrappers.push(false);
            label = inner;
        } else {
            break;
        }
    }
    let mut ty = resolver
        .resolve_named_type(file, label, &[], &BTreeMap::new())
        .ok()?;
    while let Some(nullable) = wrappers.pop() {
        ty = if nullable {
            resolver.types.option(ty)
        } else {
            resolver.types.list(ty)
        };
    }
    Some(ty)
}

fn contains_generic_param(
    arena: &sema::TypeArena,
    id: sema::TypeId,
    generic_params: &BTreeSet<String>,
) -> bool {
    if generic_params.is_empty() {
        return false;
    }
    let mut stack = vec![id];
    let mut seen = BTreeSet::new();
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur) {
            continue;
        }
        match arena.get(cur) {
            sema::TypeKind::TypeParam { name, .. } if generic_params.contains(name) => return true,
            sema::TypeKind::Unknown => return true,
            sema::TypeKind::Option(inner)
            | sema::TypeKind::List(inner)
            | sema::TypeKind::Secret(inner)
            | sema::TypeKind::VirtualAdapter(inner) => stack.push(*inner),
            sema::TypeKind::KeyedTable(k, v) => stack.extend([*k, *v]),
            sema::TypeKind::Tuple(ts) => stack.extend(ts.iter().copied()),
            sema::TypeKind::Record(fs) => stack.extend(fs.iter().map(|(_, t)| *t)),
            sema::TypeKind::Nominal(def) => {
                stack.extend(def.type_args.iter().copied());
                stack.extend(def.members.iter().filter_map(|(_, t)| *t));
            }
            _ => {}
        }
    }
    false
}
