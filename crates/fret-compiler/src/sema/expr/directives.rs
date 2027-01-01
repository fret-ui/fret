//! Static attachment validation uses the same keyword table as the loader.
use super::domains::number;
use super::*;
use crate::hir::AttachmentKind;
use crate::sema::{self, ConstValue as V};

pub(super) fn is_constant_discrete_arg(
    universe: &SemaUniverse<'_>,
    file: crate::query::FileId,
    body: &BodyHir,
    expr_id: ExprId,
    is_nominal_enum: bool,
    local_names: &BTreeSet<&str>,
) -> bool {
    let expr_id = unwrap_group(body, expr_id);
    match body.exprs().get(expr_id) {
        Some(HirExpr::Literal(Literal::Bool(_) | Literal::Null)) => true,
        // Parameterless dot-members are compile-time constants only for discrete enum
        // variants (`.Solid`). For `Bool` parameters, `.hover`, `.pressed`, `.invalid`,
        // `.rtl`, `.high_contrast`, `.reduced_motion`, etc. lower to dynamic runtime queries.
        Some(HirExpr::DotMember {
            has_argument_list: false,
            ..
        }) => is_nominal_enum,
        Some(HirExpr::Ident(sym)) => body.text(*sym).is_some_and(|name| {
            !local_names.contains(name)
                && universe
                    .resolve(file, name)
                    .is_some_and(|sym| sym.kind == ItemKind::Const)
        }),
        Some(HirExpr::Path(segs)) => {
            let Some(names) = segs.get(body.names()) else {
                return false;
            };
            if names.len() >= 2 {
                let mut prefix = String::new();
                for (i, &s) in names[..names.len() - 1].iter().enumerate() {
                    if i != 0 {
                        prefix.push_str("::");
                    }
                    let Some(part) = body.text(s) else {
                        return false;
                    };
                    prefix.push_str(part);
                }
                if is_nominal_enum
                    && universe
                        .resolve(file, &prefix)
                        .is_some_and(|sym| sym.kind == ItemKind::Enum)
                {
                    return true;
                }
            }
            body_path_string(body, expr_id).is_some_and(|path| {
                universe
                    .resolve(file, &path)
                    .is_some_and(|sym| sym.kind == ItemKind::Const)
            })
        }
        _ => false,
    }
}

fn skin_axis_key(
    body: &BodyHir,
    expr_id: ExprId,
    is_bool: bool,
    arm_scope: Option<usize>,
    arm_locals: &BTreeSet<String>,
) -> Option<String> {
    let expr_id = unwrap_group(body, expr_id);
    match *body.exprs().get(expr_id)? {
        HirExpr::DotMember {
            name,
            has_argument_list: false,
            ..
        } if is_bool => Some(format!(".{}", body.text(name)?)),
        HirExpr::TokenRef(segs, _) => {
            let names = segs.get(body.names())?;
            let mut out = String::from("$");
            for (i, &sym) in names.iter().enumerate() {
                if i != 0 {
                    out.push('.');
                }
                out.push_str(body.text(sym)?);
            }
            Some(out)
        }
        HirExpr::Field {
            base,
            field,
            optional,
            ..
        } => {
            let parent = skin_axis_key(body, base, false, arm_scope, arm_locals)?;
            let sep = if optional { "?." } else { "." };
            Some(format!("{parent}{sep}{}", body.text(field)?))
        }
        HirExpr::Ident(sym) => {
            let name = body.text(sym)?;
            if arm_locals.contains(name)
                && let Some(scope) = arm_scope
            {
                Some(format!("@arm{scope}::{name}"))
            } else {
                Some(name.to_owned())
            }
        }
        HirExpr::Path(_) | HirExpr::Specialized(_) => body_path_string(body, expr_id),
        _ => None,
    }
}

fn curve(b: &BodyHir, e: ExprId) -> bool {
    let Some(HirExpr::DotMember { name, args, .. }) = b.exprs().get(unwrap_group(b, e)) else {
        return false;
    };
    match (b.text(*name), args.get(b.args()).unwrap_or_default()) {
        (Some("linear" | "ease" | "ease_in" | "ease_out" | "ease_in_out"), []) => true,
        (Some("cubic_bezier"), [a, x, c, y]) => {
            [a, x, c, y].into_iter().enumerate().all(|(i, a)| {
                let HirArg::Value(e) = *a else { return false };
                number(b, e)
                    .is_some_and(|(v, u)| u.is_empty() && (i % 2 == 1 || (0.0..=1.0).contains(&v)))
            })
        }
        (Some("spring"), [HirArg::Value(d), HirArg::Value(k)]) => {
            number(b, *d).is_none_or(|(v, u)| matches!(u, "s" | "ms") && v > 0.0)
                && number(b, *k).is_none_or(|(v, u)| u.is_empty() && v > 0.0)
        }
        (Some("steps"), [HirArg::Value(n), HirArg::Value(side)]) => {
            matches!(number(b,*n),Some((v,"")) if (1.0..=65535.0).contains(&v) && v.fract()==0.0)
                && matches!(dot_member_name(b, *side), Some("start" | "end"))
        }
        _ => false,
    }
}

fn anchor_size(b: &BodyHir, e: ExprId) -> Option<u64> {
    use fret_loader::schema::AnchorSizeKeyword;
    let choice = |x| AnchorSizeKeyword::from_name(dot_member_name(b, unwrap_group(b, x))?);
    if let Some(HirExpr::List(args)) = b.exprs().get(unwrap_group(b, e)) {
        let values = args.get(b.args())?;
        if values.is_empty() {
            return None;
        }
        values.iter().try_fold(0, |flags, arg| {
            let HirArg::Value(value) = *arg else {
                return None;
            };
            choice(value)?.combine(flags)
        })
    } else {
        Some(choice(e)?.flags())
    }
}

impl ExprChecker<'_> {
    pub(super) fn static_value(
        &self,
        e: ExprId,
        env: &LocalEnv,
        tokens: bool,
        allow_readonly_params: bool,
    ) -> bool {
        let b = self.body;
        !provenance::any(b, e, env, |id, x| match x {
            HirExpr::Literal(Literal::Length(k)) => b
                .text(k)
                .and_then(split_numeric)
                .is_some_and(|(_, u)| matches!(u, "vw" | "vh" | "vmin" | "vmax" | "fr")),
            HirExpr::TokenRef(path, _) => {
                !tokens
                    || path
                        .get(b.names())
                        .and_then(|n| n.first())
                        .and_then(|s| b.text(*s))
                        .is_none_or(|s| matches!(s, "view" | "env"))
            }
            HirExpr::Ident(_) | HirExpr::Path(_) => body_path_string(b, id).is_none_or(|n| {
                if let Some((name, _)) = n.rsplit_once("::")
                    && self
                        .universe
                        .resolve(self.owner.file, name)
                        .is_some_and(|s| s.kind == ItemKind::Enum)
                {
                    return false;
                }
                if let Some(local) = env.locals.get(&n) {
                    return !(allow_readonly_params && local.is_param && !local.writable);
                }
                self.universe.resolve(self.owner.file, &n).is_none_or(|s| {
                    !matches!(
                        s.kind,
                        ItemKind::Const | ItemKind::PureAlias | ItemKind::Enum
                    )
                })
            }),
            HirExpr::Call { callee, .. } => body_path_string(b, callee).is_none_or(|name| {
                matches!(
                    name.as_str(),
                    "t" | "input_prompt" | "is_provided" | "has_slot"
                ) || self
                    .universe
                    .resolve(self.owner.file, &name)
                    .is_some_and(|s| {
                        !matches!(s.kind, ItemKind::Struct | ItemKind::Enum | ItemKind::Fn)
                    })
            }),
            HirExpr::HandleRef(_) | HirExpr::Error | HirExpr::Lambda { .. } | HirExpr::Block(_) => {
                true
            }
            _ => false,
        })
    }

    pub(super) fn patch(&mut self, patch: Handle<crate::hir::ThemePatch>, env: &LocalEnv) {
        use crate::hir::ThemePatchValue;
        let b = self.body;
        let mut schemas = BTreeMap::new();
        if let Some(scope) = self.universe.scope(self.owner.file) {
            for name in scope.local.keys() {
                if let Some(s) = scope.resolve(name).filter(|s| s.kind == ItemKind::Tokens) {
                    schemas.insert(s.owner, BTreeMap::new());
                }
            }
        }
        let mut seen = BTreeSet::new();
        let mut pending = vec![(patch, None, String::new())];
        while let Some((id, owner, prefix)) = pending.pop() {
            let Some(group) = b.patches().get(id) else {
                continue;
            };
            if group.entries.is_empty() {
                self.resolver
                    .error_at(self.owner, id, "E413", "empty theme patch");
            }
            for entry in group
                .entries
                .get(b.patch_entries().values())
                .unwrap_or_default()
            {
                let Some(&HirExpr::TokenRef(path, ns)) = b.exprs().get(entry.path) else {
                    self.resolver
                        .error_at(self.owner, entry.path, "E413", "invalid token path");
                    continue;
                };
                let names = path
                    .get(b.names())
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|s| b.text(*s))
                    .collect::<Vec<_>>();
                let n = usize::from(ns) + 1;
                let Some((head, tail)) = names.split_at_checked(n) else {
                    self.resolver
                        .error_at(self.owner, entry.path, "E413", "invalid patch path");
                    continue;
                };
                let head = head.join("::");
                let explicit = self
                    .universe
                    .resolve(self.owner.file, &head)
                    .filter(|s| s.kind == ItemKind::Tokens);
                let qualified =
                    entry.has_dollar || ns > 0 || (prefix.is_empty() && explicit.is_some());
                let (schema, mut key, tail) = if qualified {
                    let Some(s) = explicit else {
                        self.resolver.error_at(
                            self.owner,
                            entry.path,
                            "E413",
                            "patch requires a user token schema",
                        );
                        continue;
                    };
                    (Some(s.owner), String::new(), tail)
                } else {
                    (owner, prefix.clone(), names.as_slice())
                };
                for name in tail {
                    key.push_str(&token_key_segment(name));
                }
                let e = match entry.value {
                    ThemePatchValue::Group(g) => {
                        pending.push((g, schema, key));
                        continue;
                    }
                    ThemePatchValue::Expr(e) => e,
                };
                if let Some(o) = schema {
                    schemas.entry(o).or_default();
                }
                let mut candidates = Vec::new();
                for (&o, fields) in &mut schemas {
                    if schema.is_some_and(|s| s != o) {
                        continue;
                    }
                    if let Some((_, _, sb)) = self.universe.body(o) {
                        if fields.is_empty() {
                            sema::resolve::collect_token_fields(sb, sb.root().fields, "", fields);
                        }
                        if let Some(&(ty, _)) = fields.get(&key) {
                            candidates.push((o, sb, ty));
                        }
                    }
                }
                let [(o, sb, t)] = candidates.as_slice() else {
                    self.resolver.error_at(
                        self.owner,
                        entry.path,
                        "E413",
                        format!("unknown or ambiguous theme token {key}"),
                    );
                    continue;
                };
                if !seen.insert((*o, key.clone())) {
                    self.resolver.error_at(
                        self.owner,
                        entry.path,
                        "E207",
                        format!("duplicate theme patch token {key}"),
                    );
                }
                let token = matches!(
                    b.exprs().get(unwrap_group(b, e)),
                    Some(HirExpr::TokenRef(..))
                );
                if matches!(b.exprs().get(unwrap_group(b,e)), Some(HirExpr::DotMember {has_argument_list:true,name,..}) if matches!(b.text(*name),Some("inherit"|"transparent")))
                {
                    self.resolver.error_at(
                        self.owner,
                        e,
                        "E413",
                        "theme patch requires a static ink value",
                    );
                }
                if !self.static_value(e, env, token, false) {
                    self.resolver.error_at(
                        self.owner,
                        e,
                        "E413",
                        "theme patch requires a constant or static user token",
                    );
                    continue;
                }
                if let Ok(ty) = self
                    .resolver
                    .resolve_hir_type(*o, sb, *t, &TypeSubst::new())
                {
                    if !token && ty == self.resolver.types.text_style() {
                        self.resolver.error_at(
                            self.owner,
                            e,
                            "E413",
                            "TextStyle patches require a static token reference",
                        );
                        continue;
                    }
                    self.check_expr_assigned(e, env, ty);
                    if !token
                        && !matches!(dot_member_name(b, e), Some("inherit" | "transparent"))
                        && self
                            .resolver
                            .eval_const_expr(self.owner, b, e, &Default::default(), Some(ty))
                            .is_none()
                    {
                        self.resolver.error_at(
                            self.owner,
                            e,
                            "E413",
                            "theme patch value must fold statically",
                        );
                    }
                }
            }
        }
    }
    pub(super) fn check_directives(&mut self) {
        let b = self.body;
        for (id, a) in b.attachments().iter() {
            if b.root().kind == ItemKind::Skin && a.patch.is_some() {
                self.resolver
                    .error_at(self.owner, id, "E505", "skins cannot attach theme patches");
            }
            if b.root().kind == ItemKind::ModOverride
                && (a.patch.is_some()
                    || matches!(
                        a.kind,
                        AttachmentKind::Directive(
                            fret_syntax::BuiltinDirective::Wire
                                | fret_syntax::BuiltinDirective::ItemGroup
                        )
                    ))
            {
                self.resolver.error_at(
                    self.owner,
                    id,
                    "E507",
                    "Mod overrides cannot attach wires, item groups or theme patches",
                );
            }
            let AttachmentKind::Directive(d) = a.kind else {
                continue;
            };
            let d = d.name();
            if matches!(b.root().kind, ItemKind::Skin | ItemKind::ModOverride)
                && !matches!(d, "animation" | "transition" | "material")
            {
                self.resolver.error_at(
                    self.owner,
                    id,
                    "E505",
                    "directive not allowed in static style",
                );
            }
            let args = a.args.get(b.args()).unwrap_or_default();
            if d == "item_group"
                && (!args.is_empty()
                    || !b.nodes().values().iter().any(|n| {
                        nominal_name(b, n.tag)
                            .as_deref()
                            .is_some_and(fret_loader::schema::AuthoringSchema::is_layout_container)
                            && sema::component::structure::node_items(b, n)
                                .any(|s| s == HirStmt::Attach(id))
                    }))
            {
                self.resolver.error_at(
                    self.owner,
                    id,
                    "E505",
                    "@item_group requires a layout container and no arguments",
                );
            }
            if d == "wire"
                && a.wire.is_none()
                && !matches!(args,[HirArg::Value(e)] if body_path_string(b,*e).and_then(|path|self.universe.protocol_role(self.owner.file,&path)).is_some())
            {
                self.resolver
                    .error_at(self.owner, id, "E205", "unknown @wire controller or role");
            }
            if d == "animation"
                && arg(b, args, "restart").is_some()
                && (arg(b, args, "iterations").and_then(|e| dot_member_name(b, e))
                    == Some("infinite")
                    || arg(b, args, "phase").and_then(|e| dot_member_name(b, e)) == Some("exit"))
            {
                self.resolver.error_at(
                    self.owner,
                    id,
                    "E205",
                    "restart requires a finite non-exit animation",
                );
            }
            if d == "visual_from"
                && !matches!(args.first(),Some(HirArg::Value(e)) if matches!(b.exprs().get(*e),Some(HirExpr::HandleRef(_))))
            {
                self.resolver
                    .error_at(self.owner, id, "E205", "visual_from requires a handle");
            }
            if d == "animation"
                && let Some(frames) = arg(b, args, "frames")
            {
                let target = body_path_string(b, frames)
                    .and_then(|name| self.universe.resolve(self.owner.file, &name))
                    .filter(|sym| sym.kind == ItemKind::Keyframes);
                if let Some(sym) = target {
                    if matches!(b.root().kind, ItemKind::Skin | ItemKind::ModOverride)
                        && self.universe.body(sym.owner).is_some_and(|(_, _, body)| {
                            body.stmts().iter().any(|s| {
                                matches!(
                                    s,
                                    HirStmt::Control(Control::Emit | Control::WriteIntent, _)
                                )
                            })
                        })
                    {
                        self.resolver.error_at(
                            self.owner,
                            id,
                            "E504",
                            "skin or Mod animation cannot reference keyframes that emit actions",
                        );
                    }
                } else {
                    self.resolver.error_at(
                        self.owner,
                        id,
                        "E212",
                        "animation frames must resolve to a keyframes declaration",
                    );
                }
            }
            if d == "flip"
                && (a.container == crate::hir::Container::Standalone
                    || args
                        .iter()
                        .filter(|a| matches!(a,HirArg::Named(n,_) if b.text(*n)==Some("duration")))
                        .count()
                        != 1
                    || arg(b, args, "key").is_some_and(|e| {
                        self.resolver
                            .eval_const_expr(self.owner, b, e, &Default::default(), None)
                            .is_none()
                    }))
            {
                self.resolver.error_at(
                    self.owner,
                    id,
                    "E205",
                    "@flip requires a duration and a non-empty public constant key when specified",
                );
            }
            for argument in args {
                let HirArg::Named(k, e) = *argument else {
                    continue;
                };
                let Some(k) = b.text(k) else {
                    continue;
                };
                let n = dot_member_name(b, e);
                if d == "focus"
                    && matches!(k, "up" | "down" | "left" | "right" | "next" | "previous")
                    && (matches!(b.exprs().get(e), Some(HirExpr::Literal(_)))
                        || matches!(b.exprs().get(e),Some(HirExpr::HandleRef(h)) if !b.nodes().values().iter().any(|n|n.handle.and_then(|id|b.exprs().get(id))==Some(&HirExpr::HandleRef(*h)))))
                {
                    self.resolver
                        .error_at(self.owner, e, "E205", "expected a visible NodeRef");
                }
                let val = number(b, e);
                let err = match (d, k) {
                    ("transition", "prop")
                        if !fret_loader::schema::AnimProp::ALL
                            .iter()
                            .any(|p| Some(p.as_str()) == n) =>
                    {
                        Some(("E212", "property is not animatable"))
                    }
                    ("flip" | "transition" | "animation", "duration")
                        if val.is_some_and(|(v, u)| {
                            v < 0.0
                                || v > match u {
                                    "ms" => 60000.0,
                                    "s" => 60.0,
                                    _ => -1.0,
                                }
                        }) =>
                    {
                        Some(("E205", "expected a finite Duration"))
                    }
                    ("flip" | "transition", "curve")
                        if matches!(
                            b.exprs().get(unwrap_group(b, e)),
                            Some(HirExpr::DotMember { .. } | HirExpr::Literal(_))
                        ) && !curve(b, e) =>
                    {
                        Some(("E205", "invalid curve"))
                    }
                    ("flip", "key") if matches!(b.exprs().get(e),Some(HirExpr::Literal(Literal::Str(s))) if b.text(*s)==Some("\"\"")) => {
                        Some(("E205", "expected a non-empty public constant"))
                    }
                    ("virtual", "extent" | "row_extent" | "col_extent")
                        if val.is_some_and(|(v, u)| v <= 0.0 || u == "%") || percent_expr(b, e) =>
                    {
                        Some((
                            "E205",
                            "virtual extent must be a positive non-percent length",
                        ))
                    }
                    ("anchor_to", "size") if anchor_size(b, e).is_none() => {
                        Some(("E205", "invalid anchor sizing flags"))
                    }
                    ("anchor_to", "gap" | "cross_offset" | "margin")
                        if matches!(
                            b.exprs().get(e),
                            Some(HirExpr::Record(_) | HirExpr::Literal(_))
                        ) && !matches!(val, Some((_, "dp" | "px" | "rem" | "vw" | "vh"))) =>
                    {
                        Some(("E205", "expected a length"))
                    }
                    ("anchor_to", "limit_shift") if matches!(b.exprs().get(e),Some(HirExpr::Literal(l)) if !matches!(l,Literal::Bool(_))) => {
                        Some(("E205", "expected a boolean"))
                    }
                    _ if AuthoringSchema::directive(d)
                        .and_then(|s| s.argument(k))
                        .is_some_and(|arg| {
                            !arg.keywords().is_empty()
                                && !arg.keyword_list()
                                && n.is_none_or(|x| {
                                    !arg.keywords().contains(&x) && !arg.aliases().contains(&x)
                                })
                        }) =>
                    {
                        Some(("E205", "invalid keyword"))
                    }
                    _ => None,
                };
                if let Some((code, message)) = err {
                    self.push_error(self.expr_span(e), code, format!("@{d} {k}: {message}"));
                }
            }
        }
    }
}
fn percent_expr(b: &BodyHir, e: ExprId) -> bool {
    let mut work = vec![e];
    while let Some(e) = work.pop() {
        match b.exprs().get(unwrap_group(b, e)) {
            Some(HirExpr::Call { callee, .. }) => {
                if body_path_string(b, *callee).as_deref() == Some("pct") {
                    return true;
                }
            }
            Some(HirExpr::Binary { lhs, rhs, .. }) => work.extend([*rhs, *lhs]),
            _ if matches!(number(b, e), Some((_, "%"))) => return true,
            _ => {}
        }
    }
    false
}

fn arg(b: &BodyHir, a: &[HirArg], key: &str) -> Option<ExprId> {
    a.iter().find_map(|x| match *x {
        HirArg::Named(k, v) if b.text(k) == Some(key) => Some(v),
        _ => None,
    })
}
fn spatial_property(name: &str) -> bool {
    fret_loader::schema::AnimProp::from_name(name.trim_start_matches('.'))
        .is_none_or(|prop| prop.conflicts_with_flip())
}

// These summaries are shared across all nodes and forwarded component roots
// visited by one style check. A body without choreography has no targets to index.
#[derive(Default)]
struct SpatialWriters {
    frames: rustc_hash::FxHashMap<OwnerId, bool>,
    targets: rustc_hash::FxHashMap<OwnerId, rustc_hash::FxHashSet<crate::hir::Symbol>>,
}

impl SpatialWriters {
    fn frames(&mut self, u: &SemaUniverse<'_>, owner: OwnerId, name: &str) -> bool {
        let Some(target) = u.resolve(owner.file, name) else {
            return true;
        };
        *self.frames.entry(target.owner).or_insert_with(|| {
            u.body(target.owner).is_none_or(|(_, _, frames)| {
                frames.attrs().values().iter().any(|attr| {
                    matches!(attr, HirAttr::Property(Some(k), _) if frames.text(*k).is_some_and(spatial_property))
                })
            })
        })
    }

    fn choreography(
        &mut self,
        u: &SemaUniverse<'_>,
        owner: OwnerId,
        b: &BodyHir,
        handle: ExprId,
    ) -> bool {
        use crate::hir::{DigestSite, Motion};
        let Some(HirExpr::HandleRef(name)) = b.exprs().get(handle) else {
            return false;
        };
        if let Some(targets) = self.targets.get(&owner) {
            return targets.contains(name);
        }
        let mut targets = rustc_hash::FxHashSet::default();
        if b.digests()
            .iter()
            .any(|site| site.site == DigestSite::Choreography)
        {
            for &stmt in b.stmts() {
                let HirStmt::Motion(Motion::Target, block) = stmt else {
                    continue;
                };
                let items = b.block(block).unwrap_or_default();
                let spatial = items.iter().any(|s| {
                    let HirStmt::Motion(kind @ (Motion::Play | Motion::Tween), track) = *s else {
                        return false;
                    };
                    let target = b
                        .block(track)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Label(k) | HirStmt::Binder(k) => b.text(k).map(str::to_owned),
                            HirStmt::Expr(e) => body_path_string(b, e),
                            _ => None,
                        });
                    target.is_none_or(|target| {
                        if kind == Motion::Play {
                            self.frames(u, owner, &target)
                        } else {
                            spatial_property(&target)
                        }
                    })
                });
                if spatial {
                    for &item in items {
                        if let HirStmt::Expr(e) = item
                            && let Some(&HirExpr::HandleRef(k)) = b.exprs().get(e)
                        {
                            targets.insert(k);
                        }
                    }
                }
            }
        }
        let found = targets.contains(name);
        self.targets.insert(owner, targets);
        found
    }
}

struct Effects<'a> {
    writers: &'a mut SpatialWriters,
    mask: bool,
    blend: bool,
    flips: usize,
    choreography: bool,
    conflict: bool,
}
impl<'a> Effects<'a> {
    fn new(writers: &'a mut SpatialWriters) -> Self {
        Self {
            writers,
            mask: false,
            blend: false,
            flips: 0,
            choreography: false,
            conflict: false,
        }
    }
    fn collect(&mut self, u: &SemaUniverse<'_>, o: OwnerId, b: &BodyHir, s: HirStmt) {
        let mut work = vec![s];
        while let Some(s) = work.pop() {
            match s {
                HirStmt::Attr(id) => {
                    if let Some(HirAttr::Property(Some(k), e)) = b.attrs().get(id) {
                        match b.text(*k) {
                            Some("mask") => self.mask |= dot_member_name(b, *e) != Some("none"),
                            Some("blend_mode") => self.blend = true,
                            _ => {}
                        }
                    }
                }
                HirStmt::Attach(id) => {
                    if let Some(a) = b.attachments().get(id)
                        && let AttachmentKind::Directive(d) = a.kind
                    {
                        match d.name() {
                            "flip" => self.flips += 1,
                            "animation" => {
                                let args = a.args.get(b.args()).unwrap_or_default();
                                self.conflict |= arg(b, args, "frames")
                                    .and_then(|e| body_path_string(b, e))
                                    .is_none_or(|name| self.writers.frames(u, o, &name));
                            }
                            "transition" => {
                                let args = a.args.get(b.args()).unwrap_or_default();
                                self.conflict |= arg(b, args, "prop")
                                    .and_then(|e| dot_member_name(b, e))
                                    .is_none_or(spatial_property);
                            }
                            _ => {}
                        }
                    }
                }
                HirStmt::Rule(_) | HirStmt::SkinMatch(_) => {
                    for block in sema::rule_blocks(b, s) {
                        work.extend_from_slice(b.block(block).unwrap_or_default());
                    }
                }
                HirStmt::Control(Control::Scope, sc) => {
                    work.extend_from_slice(b.block(sc).unwrap_or_default())
                }
                _ => {}
            }
        }
    }
    fn block(&mut self, u: &SemaUniverse<'_>, o: OwnerId, b: &BodyHir, sc: Block) {
        for s in b.block(sc).unwrap_or_default() {
            self.collect(u, o, b, *s);
        }
    }
    fn node(&mut self, u: &SemaUniverse<'_>, o: OwnerId, b: &BodyHir, node: &HirNode) {
        // A skin spread must not reduce the depth at which forwarded ownership
        // is checked. Visit each owner once without recursing on the Rust stack.
        let mut visited = BTreeSet::new();
        let mut roots = Vec::new();
        let mut current = Some((o, b, node));
        while let Some((owner, body, root)) = current.take().or_else(|| roots.pop()) {
            self.collect_root(u, owner, body, root, &mut visited);
            if let Some(target) =
                nominal_name(body, root.tag).and_then(|tag| u.resolve(owner.file, &tag))
                && target.kind == ItemKind::Component
                && visited.insert(target.owner)
                && let Some((_, _, child)) = u.body(target.owner)
                && let Some(scope) = component_body_block(child)
            {
                for stmt in child.block(scope).unwrap_or_default().iter().rev() {
                    if let HirStmt::Node(id) = *stmt
                        && let Some(next) = child.nodes().get(id)
                    {
                        roots.push((target.owner, child, next));
                    }
                }
            }
        }
    }
    fn collect_root(
        &mut self,
        u: &SemaUniverse<'_>,
        o: OwnerId,
        b: &BodyHir,
        node: &HirNode,
        visited: &mut BTreeSet<OwnerId>,
    ) {
        use crate::sema::component::{collect_attached_skins, structure::node_items};
        // Each component root owns its own handle namespace. Fold its writers
        // into the same summary as forwarded directives before checking conflicts.
        self.choreography |= node
            .handle
            .is_some_and(|h| self.writers.choreography(u, o, b, h));
        let contract = nominal_name(b, node.tag)
            .and_then(|n| u.resolve(o.file, &n))
            .and_then(|s| u.component_contracts.get(&s.owner));
        for s in node_items(b, node) {
            if let HirStmt::Attr(id) = s
                && let Some(HirAttr::Property(Some(k), _)) = b.attrs().get(id)
                && let Some(name) = b.text(*k)
                && contract.is_some_and(|c| c.parameters.contains_key(name))
            {
                continue;
            }
            if !matches!(s, HirStmt::Control(..)) {
                self.collect(u, o, b, s);
            }
        }
        let dynamic = crate::sema::component::node_prop_expr(b, node, "skin").is_some_and(|e| {
            matches!(
                b.exprs().get(unwrap_group(b, e)),
                Some(HirExpr::Ternary { .. } | HirExpr::Match { .. })
            )
        });
        let direct_conflict = self.conflict;
        let mut pending = collect_attached_skins(u, o.file, b, node)
            .into_iter()
            .filter_map(|s| s.owner)
            .collect::<Vec<_>>();
        while let Some(owner) = pending.pop() {
            if visited.insert(owner)
                && let Some((_, _, skin)) = u.body(owner)
            {
                if let Some(sum) = u.skins.get(&owner) {
                    pending.extend(sum.spreads.iter().copied());
                }
                for sk in skin.skins().values() {
                    self.block(u, owner, skin, sk.effects);
                }
            }
        }
        if dynamic {
            self.conflict = direct_conflict;
        }
    }
}
impl ExprChecker<'_> {
    pub(super) fn check_skin_args(&mut self, e: ExprId, env: &LocalEnv) -> Option<OwnerId> {
        let b = self.body;
        let head = match b.exprs().get(e) {
            Some(HirExpr::Call { callee, .. }) => *callee,
            Some(HirExpr::Literal(Literal::Null)) => return None,
            _ => e,
        };
        let name = body_path_string(b, head);
        let Some(sym) = name
            .as_deref()
            .filter(|n| !env.locals.contains_key(*n))
            .and_then(|n| self.universe.resolve(self.owner.file, n))
            .filter(|s| s.kind == ItemKind::Skin)
        else {
            if let Some(name) = name
                && !env.locals.contains_key(&name)
                && self.universe.resolve(self.owner.file, &name).is_none()
            {
                self.push_error(
                    self.expr_span(head),
                    "E416",
                    format!("unknown skin `{name}`"),
                );
            } else {
                self.expr_error(e, "E416", "expected a skin or null in the skin list");
            }
            return None;
        };
        let (_, _, skin) = self.universe.body(sym.owner)?;
        // Calls bind and check their arguments in the expression walk. Bare
        // references still need the required-parameter check.
        if head == e {
            self.bind_arguments(
                e,
                Default::default(),
                sym.owner,
                skin,
                skin.params().values(),
            );
        }
        Some(sym.owner)
    }
    pub(super) fn check_static_styles(&mut self) {
        let b = self.body;
        let mut writers = SpatialWriters::default();
        for sk in b.skins().values() {
            let mut fx = Effects::new(&mut writers);
            fx.block(self.universe, self.owner, b, sk.effects);
            if fx.mask && fx.blend {
                self.resolver.error_owner(
                    self.owner,
                    "E205",
                    "mask conflicts with an explicit blend_mode",
                );
            }
        }
        let mut local_names = BTreeSet::new();
        for param in b.params().values() {
            if let Some(name) = b.text(param.name) {
                local_names.insert(name);
            }
        }
        for stmt in b.stmts() {
            if let HirStmt::Binder(sym) = *stmt
                && let Some(name) = b.text(sym)
            {
                local_names.insert(name);
            }
        }
        for pat in b.patterns().values() {
            if let HirPattern::Bind(sym) = *pat
                && let Some(name) = b.text(sym)
            {
                local_names.insert(name);
            }
        }
        for (id, n) in b.nodes().iter() {
            let mut fx = Effects::new(&mut writers);
            fx.node(self.universe, self.owner, b, n);
            if fx.mask && fx.blend {
                self.resolver.error_at(
                    self.owner,
                    id,
                    "E205",
                    "mask conflicts with an explicit blend_mode",
                );
            }
            if fx.flips > 1 {
                self.resolver
                    .error_at(self.owner, id, "E205", "only one @flip is allowed");
            }
            if fx.flips > 0 && fx.conflict {
                self.resolver.error_at(
                    self.owner,
                    id,
                    "E212",
                    "@flip conflicts with a spatial motion property on this node",
                );
            }
            if fx.flips > 0 && fx.choreography {
                self.resolver
                    .error_at(self.owner, id, "E212", "@flip conflicts with choreography");
            }
            let mut unshared_variants = 1usize;
            let mut shared_axes = BTreeMap::<(String, TypeId), usize>::new();
            for call in crate::sema::component::collect_attached_skin_calls(
                self.universe,
                self.owner.file,
                b,
                n,
            ) {
                if let Some(o) = call.skin.owner
                    && let Some((_, _, sb)) = self.universe.body(o)
                {
                    let mut positional = Vec::new();
                    let mut named = BTreeMap::<&str, ExprId>::new();
                    for arg in &call.args {
                        match *arg {
                            HirArg::Value(e) => positional.push(e),
                            HirArg::Named(k, e) => {
                                if let Some(name) = b.text(k) {
                                    named.insert(name, e);
                                }
                            }
                            _ => {}
                        }
                    }
                    for (idx, p) in sb.params().values().iter().enumerate() {
                        let Some(t) = p.ty else { continue };
                        let Ok(t) = self
                            .resolver
                            .resolve_hir_type(o, sb, t, &Default::default())
                        else {
                            continue;
                        };
                        let base_ty = self.resolver.types.strip_option(t);
                        let (size, is_nominal_enum, is_bool) =
                            match self.resolver.types.get(base_ty) {
                                TypeKind::Nominal(d)
                                    if matches!(
                                        d.kind,
                                        crate::sema::types::NominalKind::Enum
                                            | crate::sema::types::NominalKind::PreludeEnum
                                    ) && !d.members.is_empty()
                                        && d.members
                                            .iter()
                                            .all(|(_, payload)| payload.is_none()) =>
                                {
                                    (d.members.len(), true, false)
                                }
                                TypeKind::Primitive(crate::sema::types::PrimitiveType::Bool) => {
                                    (2, false, true)
                                }
                                _ => continue,
                            };
                        let axis_size = size + usize::from(self.resolver.types.is_option(t));
                        let bound = sb
                            .text(p.name)
                            .and_then(|name| named.get(name).copied())
                            .or_else(|| positional.get(idx).copied());
                        if let Some(arg_expr) = bound {
                            let arg_expr = unwrap_group(b, arg_expr);
                            if is_constant_discrete_arg(
                                self.universe,
                                self.owner.file,
                                b,
                                arg_expr,
                                is_nominal_enum,
                                &local_names,
                            ) {
                                continue;
                            }
                            if let Some(key) = skin_axis_key(
                                b,
                                arg_expr,
                                is_bool,
                                call.arm_scope,
                                &call.arm_locals,
                            ) {
                                let entry = shared_axes.entry((key, base_ty)).or_insert(axis_size);
                                *entry = (*entry).max(axis_size);
                                continue;
                            }
                        }
                        unshared_variants = unshared_variants.saturating_mul(axis_size);
                    }
                }
            }
            let variants = shared_axes
                .values()
                .fold(unshared_variants, |acc, &axis| acc.saturating_mul(axis));
            if variants > 64 {
                self.resolver.error_at_with_help(
                    self.owner,
                    id,
                    "E416",
                    format!("skin combination requires {variants} variants (limit 64 variants)"),
                    Some("Reduce the number of independent lookup axes. Pass the same Bool or unit enum to skins that share a variant."),
                );
            }
        }
        if b.root().kind == ItemKind::ModOverride {
            self.check_mod_bounds();
        }
    }
    fn check_mod_bounds(&mut self) {
        let b = self.body;
        for (id, a) in b.attachments().iter() {
            let AttachmentKind::Directive(d) = a.kind else {
                continue;
            };
            if d.name() != "animation" {
                continue;
            }
            let args = a.args.get(b.args()).unwrap_or_default();
            let kw = |k| arg(b, args, k).and_then(|e| dot_member_name(b, e));
            let mut value = |key, default| {
                arg(b, args, key)
                    .and_then(|e| {
                        self.resolver
                            .eval_const_expr(self.owner, b, e, &BTreeMap::new(), None)
                    })
                    .and_then(|v| v.as_f64())
                    .unwrap_or(default)
            };
            let duration = value("duration", 0.0);
            let delay = value("delay", 0.0);
            let iterations = value("iterations", 1.0);
            if delay < 0.0
                || duration < 0.0
                || !(1.0..=16.0).contains(&iterations)
                || (duration == 0.0 && iterations > 1.0)
                || delay + duration * iterations
                    > if kw("phase") == Some("exit") {
                        500.0
                    } else {
                        2000.0
                    }
                || kw("iterations") == Some("infinite")
                || kw("reduced_motion") == Some("keep")
            {
                self.resolver
                    .error_at(self.owner, id, "E613", "animation exceeds Mod limits");
            }
        }
        // Each override part has its own concurrency budget.
        if b.stmts().iter().any(|stmt| matches!(*stmt, HirStmt::Control(Control::Part, block)
            if !hir_mod_track_peak(b, self.owner, block, &mut self.resolver).is_ok_and(|peak| peak <= 4))) {
            self.resolver.error_owner(
                self.owner,
                "E613",
                "Mod motion requires static track keys and at most four concurrent tracks",
            );
        }
        for (id, a) in b.attrs().iter() {
            if let HirAttr::Property(Some(k), e) = *a
                && let Some(key) = b.text(k)
            {
                let invalid = match (key, b.exprs().get(unwrap_group(b, e))) {
                    ("filter_blur", _) => number(b, e).is_some_and(|(v, _)| v > 64.0),
                    ("drop_shadow" | "text_shadow", Some(HirExpr::Record(fields))) => {
                        fields.get(b.args()).unwrap_or_default().iter().any(|a| {
                            let HirArg::Named(k, x) = *a else {
                                return false;
                            };
                            let limit = match (key, b.text(k)) {
                                (_, Some("blur")) => 64.0,
                                ("text_shadow", _) => 8.0,
                                _ => 32.0,
                            };
                            number(b, x).is_some_and(|(v, _)| v.abs() > limit)
                        })
                    }
                    _ => false,
                };
                if invalid {
                    self.resolver.error_at(
                        self.owner,
                        id,
                        "E613",
                        format!("`{key}` exceeds Mod bounds"),
                    );
                }
            }
        }
    }
}

// Select at most five distinct tracks with compatible match arms. Depth is
// bounded by the admission limit, independent of HIR nesting depth.
type ArmPath = Vec<(usize, usize)>;
fn compatible_peak(tracks: &[Vec<&ArmPath>], selected: &mut ArmPath, limit: u8) -> u8 {
    let mut best = 0;
    for (i, sites) in tracks.iter().enumerate() {
        if tracks.len() - i <= usize::from(best) {
            break;
        }
        for site in sites {
            if site
                .iter()
                .any(|(group, arm)| selected.iter().any(|(g, a)| g == group && a != arm))
            {
                continue;
            }
            let mark = selected.len();
            selected.extend_from_slice(site);
            let peak = if limit == 1 {
                1
            } else {
                1 + compatible_peak(&tracks[i + 1..], selected, limit - 1)
            };
            selected.truncate(mark);
            best = best.max(peak);
            if best == limit {
                return best;
            }
        }
    }
    best
}

/// Compute peak distinct concurrent motion tracks in a Mod part body.
pub(crate) fn hir_mod_track_peak(
    b: &BodyHir,
    origin: OwnerId,
    block: Block,
    resolver: &mut HirResolver<'_>,
) -> Result<u8, ()> {
    use fret_syntax::BuiltinDirective as D;
    const LIMIT: u8 = 4;
    type Guard = (usize, bool);
    type TrackSites = BTreeMap<(bool, String), Vec<(Vec<Guard>, ArmPath)>>;
    struct TrackWalk<'r, 'u> {
        guards: Vec<Guard>,
        predicates: Vec<sema::lut::MotionGuard>,
        cascade: sema::lut::Cascade,
        lets: sema::lut::LetEnv,
        mask: u32,
        choices: ArmPath,
        next_choice: usize,
        resolver: &'r mut HirResolver<'u>,
        tracks: TrackSites,
        active: BTreeSet<OwnerId>,
        expanded: BTreeSet<(OwnerId, Vec<Guard>, ArmPath)>,
    }
    let universe = resolver.universe;
    let mut state = TrackWalk {
        guards: Vec::new(),
        predicates: Vec::new(),
        cascade: Default::default(),
        lets: Vec::new(),
        mask: 0,
        choices: Vec::new(),
        next_choice: 0,
        resolver,
        tracks: TrackSites::new(),
        active: BTreeSet::new(),
        expanded: BTreeSet::new(),
    };
    let body = |id| {
        if id == origin {
            Some(b)
        } else {
            universe.body(id).map(|(_, _, b)| b)
        }
    };
    crate::hir::worklist::run(
        &mut state,
        (origin, block),
        async |mut frame, (origin, block)| {
            let b = body(origin).ok_or(())?;
            let mark = frame.lets.len();
            for &stmt in b.block(block).unwrap_or_default() {
                match stmt {
                    HirStmt::Attach(id) => {
                        let Some(a) = b.attachments().get(id) else {
                            continue;
                        };
                        let track_key = match a.kind {
                            AttachmentKind::Directive(D::Transition) => a
                                .args
                                .get(b.args())
                                .unwrap_or_default()
                                .iter()
                                .find_map(|arg| match *arg {
                                    HirArg::Named(k, e) if b.text(k) == Some("prop") => {
                                        sema::dot_member_name(b, e)
                                            .map(|p| (false, format!(".{p}")))
                                    }
                                    _ => None,
                                }),
                            AttachmentKind::Directive(D::Animation) => a
                                .args
                                .get(b.args())
                                .unwrap_or_default()
                                .iter()
                                .find_map(|arg| match *arg {
                                    HirArg::Named(k, e) if b.text(k) == Some("track") => {
                                        if let Some(name) = frame
                                            .resolver
                                            .eval_const_expr(origin, b, e, &BTreeMap::new(), None)
                                            .and_then(V::into_string)
                                            && !name.is_empty()
                                        {
                                            Some((true, name))
                                        } else {
                                            None
                                        }
                                    }
                                    _ => None,
                                }),
                            _ => continue,
                        };
                        let guards = (frame.guards.clone(), frame.choices.clone());
                        frame
                            .tracks
                            .entry(track_key.ok_or(())?)
                            .or_default()
                            .push(guards);
                    }
                    HirStmt::Declare(Declaration::Let, binding) => {
                        frame.lets.extend(sema::lut::let_binding(b, binding));
                    }
                    HirStmt::Rule(id) => {
                        if let Some(rule) = b.rules().get(id) {
                            let outer = frame.guards.len();
                            let parent = frame.cascade;
                            for (condition, effects) in sema::rule_branches(b, rule) {
                                if let Some(expr) = condition {
                                    let mut guard = sema::lut::MotionGuard {
                                        owner: origin,
                                        expr,
                                        lets: frame.lets.clone(),
                                        cascade: parent,
                                    };
                                    let mask = guard.collect(frame.resolver, b);
                                    frame.mask |= mask;
                                    frame.cascade = guard.cascade;
                                    let index = frame.predicates.len();
                                    frame.predicates.push(guard);
                                    frame.guards.push((index, true));
                                }
                                frame.child((origin, effects)).await?;
                                frame.cascade = parent;
                                if condition.is_some() {
                                    frame.guards.last_mut().ok_or(())?.1 = false;
                                }
                            }
                            frame.guards.truncate(outer);
                        }
                    }
                    HirStmt::SkinMatch(_) => {
                        let group = frame.next_choice;
                        frame.next_choice += 1;
                        for (index, arm) in sema::rule_blocks(b, stmt).into_iter().enumerate() {
                            frame.choices.push((group, index));
                            frame.child((origin, arm)).await?;
                            frame.choices.pop();
                        }
                    }
                    HirStmt::Control(Control::Spread(_), fields) => {
                        let target = sema::resolve::spread_owner(universe, origin.file, b, fields)
                            .ok_or(())?;
                        if !frame.active.insert(target) {
                            return Err(());
                        }
                        let context = (target, frame.guards.clone(), frame.choices.clone());
                        if !frame.expanded.insert(context) {
                            frame.active.remove(&target);
                            continue;
                        }
                        let skin = body(target).ok_or(())?;
                        let saved = std::mem::take(&mut frame.lets);
                        for declaration in skin.skins().values() {
                            frame.child((target, declaration.effects)).await?;
                        }
                        frame.lets = saved;
                        frame.active.remove(&target);
                    }
                    HirStmt::Control(Control::Part, _) if !frame.active.is_empty() => {}
                    HirStmt::Control(_, inner) => {
                        frame.child((origin, inner)).await?;
                    }
                    _ => {}
                }
            }
            frame.lets.truncate(mark);
            Ok(())
        },
    )?;
    if state.tracks.is_empty() {
        return Ok(0);
    }
    // A nonempty ROM table requires a nonzero reservation even for dead guards.
    let mut peak = 1;
    let mut bucket = state.mask;
    let mut values = Vec::new();
    loop {
        values.clear();
        for guard in &state.predicates {
            values.push(guard.evaluate(state.resolver, body(guard.owner).ok_or(())?, bucket, None));
        }
        let active: Vec<_> = state
            .tracks
            .values()
            .filter_map(|sites| {
                let paths: Vec<_> = sites
                    .iter()
                    .filter(|(conditions, _)| {
                        conditions
                            .iter()
                            .all(|&(i, positive)| values[i] != Some(!positive))
                    })
                    .map(|(_, path)| path)
                    .collect();
                (!paths.is_empty()).then_some(paths)
            })
            .collect();
        peak = peak.max(compatible_peak(&active, &mut Vec::new(), LIMIT + 1));
        if peak > LIMIT || usize::from(peak) == state.tracks.len() || bucket == 0 {
            break;
        }
        bucket = (bucket - 1) & state.mask;
    }
    Ok(peak)
}
