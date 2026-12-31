//! Type inference, substitution and worklist expansion of aliases and nominal declarations.

use super::*;
use crate::sema::{
    nominal_name,
    types::{NominalOrigin, TypeError},
};

enum NameResolution {
    Ready(TypeId),
    Decl(ResolvedSymbol),
}
type MemberLayout = (usize, Vec<(String, bool)>);
enum TypeTask {
    Visit(Handle<HirType>),
    Nullable(Handle<HirType>),
    Tuple(usize),
    Named(String, usize),
    Decl(Box<ResolvedSymbol>, Vec<TypeId>),
    Unknown,
    Payload(crate::hir::Block),
    Record(Vec<String>),
    ExitAlias(OwnerId),
    ExitNominal(OwnerId, TypeId, Box<MemberLayout>),
}

fn field_task(stmts: &[HirStmt]) -> TypeTask {
    stmts
        .iter()
        .find_map(type_handle)
        .map_or(TypeTask::Unknown, TypeTask::Visit)
}
fn member_blocks<'b>(
    body: &'b BodyHir,
    fields: &'b [HirStmt],
    kind: Declaration,
) -> impl Iterator<Item = (String, &'b [HirStmt])> {
    fields.iter().filter_map(move |s| {
        let HirStmt::Declare(k, b) = *s else {
            return None;
        };
        if k != kind {
            return None;
        }
        let fields = body.block(b).unwrap_or_default();
        let name = fields
            .iter()
            .find_map(|s| match *s {
                HirStmt::Label(n) | HirStmt::Binder(n) => body.text(n),
                _ => None,
            })
            .unwrap_or_default();
        Some((name.to_owned(), fields))
    })
}
fn payload_task(body: &BodyHir, stmts: &[HirStmt]) -> Option<TypeTask> {
    let block = stmts.iter().find_map(|s| match *s {
        HirStmt::Declare(Declaration::Payload, b) => Some(b),
        _ => None,
    })?;
    let fields = body.block(block)?;
    if let Some(t) = fields.iter().find_map(type_handle) {
        return Some(TypeTask::Visit(t));
    }
    fields
        .iter()
        .any(|s| matches!(s, HirStmt::Declare(Declaration::Field, _)))
        .then_some(TypeTask::Payload(block))
}

impl<'a> HirResolver<'a> {
    /// Resolves a [`HirType`] handle inside `owner` with generic substitution `subst`.
    pub fn resolve_hir_type(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        ty_id: Handle<HirType>,
        subst: &TypeSubst,
    ) -> Result<TypeId, TypeError> {
        self.resolve_tasks(Some((owner, body)), subst, TypeTask::Visit(ty_id))
    }

    /// Infers generic type arguments from a [`HirType`] against a concrete `value` type,
    /// transparently expanding generic `type` aliases (such as `type Inbox<T> = List<Packet<T>>`).
    pub fn infer_hir_type_args(
        &self,
        file: FileId,
        body: &BodyHir,
        hir_ty: Handle<HirType>,
        value: TypeId,
        type_params: &[String],
        bound: &mut TypeSubst,
    ) {
        struct InferCtx<'r, 'u> {
            resolver: &'r HirResolver<'u>,
            file: FileId,
            body: &'r BodyHir,
            type_params: &'r [String],
        }
        fn walk(
            ctx: &InferCtx<'_, '_>,
            hir_ty: Handle<HirType>,
            value: TypeId,
            bound: &mut TypeSubst,
            depth: usize,
        ) {
            let resolver = ctx.resolver;
            let body = ctx.body;
            if depth >= 32
                || resolver.types.is_null(value)
                || resolver.types.is_indeterminate(value)
            {
                return;
            }
            let Some(ty) = body.types().get(hir_ty) else {
                return;
            };
            match *ty {
                HirType::Group(block, nullable) => {
                    let inner_val = if nullable {
                        resolver.types.strip_option(value)
                    } else {
                        value
                    };
                    if let Some(HirStmt::Type(inner)) = body.block(block).and_then(|s| s.first()) {
                        walk(ctx, *inner, inner_val, bound, depth + 1);
                    }
                }
                HirType::Tuple(block, nullable) => {
                    let inner_val = if nullable {
                        resolver.types.strip_option(value)
                    } else {
                        value
                    };
                    if let TypeKind::Tuple(items) = resolver.types.get(inner_val).clone() {
                        let elems: Vec<_> = body
                            .block(block)
                            .unwrap_or_default()
                            .iter()
                            .filter_map(|s| match *s {
                                HirStmt::Type(t) => Some(t),
                                _ => None,
                            })
                            .collect();
                        if elems.len() == items.len() {
                            for (elem_hir, elem_val) in elems.into_iter().zip(items) {
                                walk(ctx, elem_hir, elem_val, bound, depth + 1);
                            }
                        }
                    }
                }
                HirType::Named {
                    path,
                    args,
                    nullable,
                } => {
                    let inner_val = if nullable {
                        resolver.types.strip_option(value)
                    } else {
                        value
                    };
                    let Some(name) = nominal_name(body, path) else {
                        return;
                    };
                    let arg_types: Vec<_> = body
                        .block(args)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|s| match *s {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })
                        .collect();
                    if arg_types.is_empty() {
                        if ctx.type_params.iter().any(|p| p == &name) {
                            bound.entry(name).or_insert(inner_val);
                        }
                        return;
                    }
                    match (name.as_str(), arg_types.as_slice()) {
                        ("List", &[elem_hir]) => {
                            if let TypeKind::List(elem_val) = *resolver.types.get(inner_val) {
                                walk(ctx, elem_hir, elem_val, bound, depth + 1);
                            }
                        }
                        ("KeyedTable", &[k, v]) => {
                            if let TypeKind::KeyedTable(key, value) = *resolver.types.get(inner_val)
                            {
                                walk(ctx, k, key, bound, depth + 1);
                                walk(ctx, v, value, bound, depth + 1);
                            }
                        }
                        ("VirtualAdapter", &[elem_hir]) => {
                            if let TypeKind::VirtualAdapter(elem_val) =
                                *resolver.types.get(inner_val)
                            {
                                walk(ctx, elem_hir, elem_val, bound, depth + 1);
                            }
                        }
                        _ => {
                            let Some(sym) = resolver.universe.resolve(ctx.file, &name) else {
                                return;
                            };
                            if sym.kind == ItemKind::TypeAlias
                                && let Some((_, _, alias_body)) = resolver.universe.body(sym.owner)
                            {
                                let alias_params = extract_type_params(alias_body);
                                if alias_params.len() == arg_types.len()
                                    && let Some(target) = alias_body
                                        .block(alias_body.root().fields)
                                        .unwrap_or_default()
                                        .iter()
                                        .find_map(|s| match *s {
                                            HirStmt::Type(t) => Some(t),
                                            _ => None,
                                        })
                                {
                                    let alias_ctx = InferCtx {
                                        resolver,
                                        file: sym.owner.file,
                                        body: alias_body,
                                        type_params: &alias_params,
                                    };
                                    let mut alias_bound = TypeSubst::new();
                                    walk(
                                        &alias_ctx,
                                        target,
                                        inner_val,
                                        &mut alias_bound,
                                        depth + 1,
                                    );
                                    for (ap, arg_hir) in alias_params.into_iter().zip(arg_types) {
                                        if let Some(&inferred_arg) = alias_bound.get(&ap) {
                                            walk(ctx, arg_hir, inferred_arg, bound, depth + 1);
                                        }
                                    }
                                }
                                return;
                            }
                            let expected_origin = NominalOrigin::new(sym.owner, sym.package);
                            if let TypeKind::Nominal(def) = resolver.types.get(inner_val).clone()
                                && def.origin == Some(expected_origin)
                                && def.type_args.len() == arg_types.len()
                            {
                                for (arg_hir, arg_val) in arg_types.into_iter().zip(def.type_args) {
                                    walk(ctx, arg_hir, arg_val, bound, depth + 1);
                                }
                            }
                        }
                    }
                }
                HirType::Error => {}
            }
        }
        let ctx = InferCtx {
            resolver: self,
            file,
            body,
            type_params,
        };
        walk(&ctx, hir_ty, value, bound, 0);
    }

    /// Resolves a named type with already-resolved type arguments.
    pub fn resolve_named_type(
        &mut self,
        file: FileId,
        name: &str,
        args: &[TypeId],
        subst: &TypeSubst,
    ) -> Result<TypeId, TypeError> {
        match self.lookup_type(file, name, args, subst)? {
            NameResolution::Ready(id) => Ok(id),
            NameResolution::Decl(sym) => self.resolve_nominal_decl(&sym, args),
        }
    }

    fn lookup_type(
        &mut self,
        file: FileId,
        name: &str,
        args: &[TypeId],
        subst: &TypeSubst,
    ) -> Result<NameResolution, TypeError> {
        match (name, args) {
            ("List", &[elem]) => return Ok(NameResolution::Ready(self.types.list(elem))),
            ("KeyedTable", &[k, v]) => {
                return self.types.keyed_table(k, v).map(NameResolution::Ready);
            }
            ("VirtualAdapter", &[elem]) => {
                return Ok(NameResolution::Ready(self.types.virtual_adapter(elem)));
            }
            ("TextStyle", []) => return Ok(NameResolution::Ready(self.types.text_style())),
            ("VirtualCell", &[elem]) => {
                return Ok(NameResolution::Ready(self.types.virtual_cell(elem)));
            }
            (_, []) => {
                if let Some(&ty) = subst.get(name) {
                    return Ok(NameResolution::Ready(ty));
                }
                // Lexical type declarations shadow prelude spellings. A value with
                // the same name must not hide a built-in type.
                if let Some(sym) = self.universe.resolve(file, name)
                    && matches!(
                        sym.kind,
                        ItemKind::Struct | ItemKind::Enum | ItemKind::TypeAlias
                    )
                {
                    return Ok(NameResolution::Decl(sym));
                }
                if let Some(prim) = PrimitiveType::from_name(name) {
                    return Ok(NameResolution::Ready(self.types.primitive(prim)));
                }
            }
            _ => {}
        }
        if let Some(sym) = self.universe.resolve(file, name) {
            return Ok(NameResolution::Decl(sym));
        }
        if args.is_empty()
            && let Some(ty) = self.types.prelude_enum(name)
        {
            return Ok(NameResolution::Ready(ty));
        }
        Err(TypeError::Unknown)
    }

    /// Instantiates a nominal declaration or expands an alias.
    pub fn resolve_nominal_decl(
        &mut self,
        sym: &ResolvedSymbol,
        args: &[TypeId],
    ) -> Result<TypeId, TypeError> {
        self.resolve_tasks(
            None,
            &TypeSubst::new(),
            TypeTask::Decl(Box::new(sym.clone()), args.to_vec()),
        )
    }

    // Resolve each payload field independently. One bad annotation must not
    // suppress errors on the remaining fields of a declaration.
    pub(super) fn resolve_payload_type(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        stmts: &[HirStmt],
        subst: &TypeSubst,
    ) -> Option<TypeId> {
        let payload = stmts.iter().find_map(|s| match *s {
            HirStmt::Declare(Declaration::Payload, b) => body.block(b),
            _ => None,
        })?;
        if let Some(t) = payload.iter().find_map(type_handle) {
            return Some(self.resolve_hir_type_reported(owner, body, t, subst));
        }
        let fields = member_blocks(body, payload, Declaration::Field)
            .filter_map(|(name, field)| {
                let ty = field.iter().find_map(type_handle)?;
                Some((name, self.resolve_hir_type_reported(owner, body, ty, subst)))
            })
            .collect::<Vec<_>>();
        (!fields.is_empty()).then(|| self.types.record(fields))
    }

    // A declaration changes the active substitution until its exit task. The
    // exit tasks double as an unwind log if a descendant fails to resolve.
    fn resolve_tasks(
        &mut self,
        root: Option<(OwnerId, &BodyHir)>,
        subst: &TypeSubst,
        first: TypeTask,
    ) -> Result<TypeId, TypeError> {
        use TypeTask::*;
        let mut scopes = Vec::<(OwnerId, &BodyHir, TypeSubst)>::new();
        let mut tasks = vec![first];
        let mut values = Vec::<TypeId>::new();
        let result = (|| {
            while let Some(task) = tasks.pop() {
                let scope = || {
                    scopes
                        .last()
                        .map(|(o, b, s)| (*o, *b, s))
                        .or_else(|| root.map(|(o, b)| (o, b, subst)))
                        .ok_or(TypeError::Unknown)
                };
                match task {
                    Visit(id) => {
                        let (_, body, _) = scope()?;
                        let ty = *body.types().get(id).ok_or(TypeError::Unknown)?;
                        match ty {
                            HirType::Error => values.push(TypeId::ERROR),
                            HirType::Group(block, nullable)
                            | HirType::Tuple(block, nullable)
                            | HirType::Named {
                                args: block,
                                nullable,
                                ..
                            } => {
                                if nullable {
                                    tasks.push(Nullable(id));
                                }
                                let mut args = body
                                    .block(block)
                                    .unwrap_or_default()
                                    .iter()
                                    .filter_map(type_handle);
                                match ty {
                                    HirType::Group(..) => {
                                        tasks.push(Visit(args.next().ok_or(TypeError::Unknown)?))
                                    }
                                    HirType::Tuple(..) => {
                                        tasks.push(Tuple(values.len()));
                                        tasks.extend(args.rev().map(Visit));
                                    }
                                    HirType::Named { path, .. } => {
                                        let name =
                                            nominal_name(body, path).ok_or(TypeError::Unknown)?;
                                        if name == "AssetRef" {
                                            let arg_handles: Vec<_> = args.collect();
                                            let id = match arg_handles.as_slice() {
                                                [arg] => {
                                                    let arg_name = body
                                                        .types()
                                                        .get(*arg)
                                                        .and_then(|t| match *t {
                                                            HirType::Named { path, .. } => {
                                                                nominal_name(body, path)
                                                            }
                                                            _ => None,
                                                        })
                                                        .ok_or(TypeError::Unknown)?;
                                                    let prim = match arg_name.as_str() {
                                                        "Icon" => PrimitiveType::AssetIcon,
                                                        "Image" => PrimitiveType::AssetImage,
                                                        "Cue" => PrimitiveType::AssetCue,
                                                        "Font" => PrimitiveType::AssetFont,
                                                        "Cursor" => PrimitiveType::AssetCursor,
                                                        _ => return Err(TypeError::Unknown),
                                                    };
                                                    self.types.primitive(prim)
                                                }
                                                _ => return Err(TypeError::Unknown),
                                            };
                                            values.push(id);
                                        } else {
                                            tasks.push(Named(name, values.len()));
                                            tasks.extend(args.rev().map(Visit));
                                        }
                                    }
                                    HirType::Error => unreachable!(),
                                }
                            }
                        }
                    }
                    Nullable(id) => {
                        let (owner, _, _) = scope()?;
                        let value = values.last_mut().ok_or(TypeError::Unknown)?;
                        *value = if self.types.as_primitive(*value)
                            == Some(PrimitiveType::UpperBound)
                        {
                            self.error_at(owner,id,"E205","UpperBound? cannot distinguish null from .unbounded; use UpperBound");
                            TypeId::ERROR
                        } else {
                            self.types.option(*value)
                        };
                    }
                    Tuple(start) => {
                        let args = values.split_off(start);
                        values.push(self.types.tuple(args));
                    }
                    Named(name, start) => {
                        let (owner, _, subst) = scope()?;
                        match self.lookup_type(owner.file, &name, &values[start..], subst) {
                            Ok(NameResolution::Ready(id)) => {
                                values.truncate(start);
                                values.push(id);
                            }
                            Ok(NameResolution::Decl(sym)) => {
                                tasks.push(Decl(Box::new(sym), values.split_off(start)))
                            }
                            // The declaration checks each member at its own source span.
                            // Keep the other members available when expanding a use site.
                            Err(TypeError::Unknown)
                                if !scopes.is_empty()
                                    && matches!(
                                        owner.local.kind,
                                        ItemKind::Struct | ItemKind::Enum
                                    ) =>
                            {
                                values.truncate(start);
                                values.push(TypeId::ERROR);
                            }
                            Err(err) => return Err(err),
                        }
                    }
                    Decl(sym, args) => {
                        let owner = sym.owner;
                        let (_, _, body) = self.universe.body(owner).ok_or(TypeError::Unknown)?;
                        let params = extract_type_params(body);
                        if params.len() != args.len() {
                            return Err(TypeError::Unknown);
                        }
                        let local = params.into_iter().zip(args.iter().copied()).collect();
                        let fields = body.block(body.root().fields).unwrap_or_default();
                        if sym.kind == ItemKind::TypeAlias {
                            if self.active_aliases.len() >= 128
                                || !self.active_aliases.insert(owner)
                            {
                                return Err(TypeError::Cycle);
                            }
                            tasks.push(ExitAlias(owner));
                            tasks.push(Visit(
                                fields
                                    .iter()
                                    .find_map(type_handle)
                                    .ok_or(TypeError::Unknown)?,
                            ));
                        } else {
                            let (kind, decl) = match sym.kind {
                                ItemKind::Struct => (NominalKind::Struct, Declaration::Field),
                                ItemKind::Enum => (NominalKind::Enum, Declaration::EnumCase),
                                _ => return Err(TypeError::Unknown),
                            };
                            let (id, fresh) = self.types.begin_nominal(
                                NominalOrigin::new(owner, sym.package),
                                args,
                                kind,
                                sym.name,
                            );
                            if !fresh {
                                values.push(id);
                                continue;
                            }
                            if self.active_nominals.len() >= 64
                                || !self.active_nominals.insert(owner)
                            {
                                self.types.rollback_nominal(id);
                                return Err(TypeError::Cycle);
                            }
                            let members = member_blocks(body, fields, decl);
                            let mut names = Vec::new();
                            let mut children = Vec::new();
                            for (name, stmts) in members {
                                let child = if kind == NominalKind::Struct {
                                    Some(field_task(stmts))
                                } else {
                                    payload_task(body, stmts)
                                };
                                names.push((name, child.is_some()));
                                children.extend(child);
                            }
                            tasks.push(ExitNominal(owner, id, Box::new((values.len(), names))));
                            tasks.extend(children.into_iter().rev());
                        }
                        scopes.push((owner, body, local));
                    }
                    Unknown => values.push(self.types.unknown()),
                    Payload(block) => {
                        let (_, body, _) = scope()?;
                        let (names, fields): (Vec<_>, Vec<_>) = member_blocks(
                            body,
                            body.block(block).unwrap_or_default(),
                            Declaration::Field,
                        )
                        .map(|(n, s)| (n, field_task(s)))
                        .unzip();
                        tasks.push(Record(names));
                        tasks.extend(fields.into_iter().rev());
                    }
                    Record(names) => {
                        let start = values.len() - names.len();
                        let fields = names.into_iter().zip(values.drain(start..)).collect();
                        values.push(self.types.record(fields));
                    }
                    ExitAlias(owner) => {
                        scopes.pop();
                        self.active_aliases.remove(&owner);
                    }
                    ExitNominal(owner, id, layout) => {
                        let (start, names) = *layout;
                        let mut results = values.drain(start..);
                        let members = names
                            .into_iter()
                            .map(|(name, present)| {
                                (name, if present { results.next() } else { None })
                            })
                            .collect();
                        drop(results);
                        self.types.finish_nominal(id, members);
                        self.active_nominals.remove(&owner);
                        scopes.pop();
                        values.push(id);
                    }
                }
            }
            values.pop().ok_or(TypeError::Unknown)
        })();
        if result.is_err() {
            for task in tasks.into_iter().rev() {
                match task {
                    ExitAlias(owner) => {
                        self.active_aliases.remove(&owner);
                    }
                    ExitNominal(owner, id, _) => {
                        self.active_nominals.remove(&owner);
                        self.types.rollback_nominal(id);
                    }
                    _ => {}
                }
            }
        }
        result
    }

    /// Checks whether a [`HirType`] preserves the `NonPercentLength` constraint across aliases.
    pub fn is_non_percent_hir_type(
        &self,
        file: FileId,
        body: &BodyHir,
        ty_id: Handle<HirType>,
    ) -> bool {
        fn check(
            universe: &SemaUniverse<'_>,
            file: FileId,
            body: &BodyHir,
            ty_id: Handle<HirType>,
            subst: &BTreeMap<String, bool>,
            remaining: &mut usize,
        ) -> bool {
            let Some(next) = remaining.checked_sub(1) else {
                return false;
            };
            *remaining = next;
            let Some(ty) = body.types().get(ty_id) else {
                return false;
            };
            match *ty {
                HirType::Group(block, _) => body
                    .block(block)
                    .and_then(|s| {
                        s.iter().find_map(|st| match *st {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })
                    })
                    .is_some_and(|inner| check(universe, file, body, inner, subst, remaining)),
                HirType::Named { path, args, .. } => {
                    let Some(name) = nominal_name(body, path) else {
                        return false;
                    };
                    let arg_tys: Vec<_> = body
                        .block(args)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|s| match *s {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })
                        .collect();
                    if arg_tys.is_empty() {
                        if let Some(&val) = subst.get(&name) {
                            return val;
                        }
                        if name == "NonPercentLength" {
                            return true;
                        }
                    }
                    let Some(sym) = universe.resolve(file, &name) else {
                        return false;
                    };
                    if sym.kind != ItemKind::TypeAlias {
                        return false;
                    }
                    let Some((_, _, alias_body)) = universe.body(sym.owner) else {
                        return false;
                    };
                    let params = extract_type_params(alias_body);
                    if params.len() != arg_tys.len() {
                        return false;
                    }
                    let mut child_subst = BTreeMap::new();
                    for (p, arg) in params.into_iter().zip(arg_tys) {
                        let val = check(universe, file, body, arg, subst, remaining);
                        child_subst.insert(p, val);
                    }
                    let Some(target) = alias_body
                        .block(alias_body.root().fields)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })
                    else {
                        return false;
                    };
                    check(
                        universe,
                        sym.owner.file,
                        alias_body,
                        target,
                        &child_subst,
                        remaining,
                    )
                }
                _ => false,
            }
        }
        let mut budget = 128;
        check(
            self.universe,
            file,
            body,
            ty_id,
            &BTreeMap::new(),
            &mut budget,
        )
    }

    pub(in crate::sema) fn resolve_hir_type_reported(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        ty_id: Handle<HirType>,
        subst: &TypeSubst,
    ) -> TypeId {
        match self.resolve_hir_type(owner, body, ty_id, subst) {
            Ok(ty) => ty,
            Err(err) => {
                self.error_at(owner, ty_id, err.code(), err.message());
                TypeId::ERROR
            }
        }
    }

    pub(in crate::sema) fn declared_value_type(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        id: ExprId,
    ) -> Option<TypeId> {
        let id = unwrap_group(body, id);
        let id = match *body.exprs().get(id)? {
            HirExpr::Call { callee, .. } => callee,
            _ => id,
        };
        let name = body_path_string(body, id)?;
        if let Some(sym) = self.universe.resolve(owner.file, &name)
            && matches!(
                sym.kind,
                ItemKind::Const | ItemKind::PureAlias | ItemKind::Fn
            )
        {
            let (_, _, decl) = self.universe.body(sym.owner)?;
            let h = decl
                .block(decl.root().fields)?
                .iter()
                .find_map(type_handle)?;
            let ty = self
                .resolve_hir_type(sym.owner, decl, h, &TypeSubst::new())
                .ok()?;
            return Some(ty);
        }
        let (ty, member) = name.rsplit_once("::")?;
        let ty = self
            .resolve_named_type(owner.file, ty, &[], &TypeSubst::new())
            .ok()?;
        self.types.variant(ty, member).map(|_| ty)
    }
}
