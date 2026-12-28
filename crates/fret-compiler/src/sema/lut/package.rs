//! Checks needing package inputs, including the canonical catalog and Mod target grants.
use super::*;
use crate::sema::{
    body_path_string, checked_span, decode_literal_string, owner_span, unwrap_group,
};

fn string(b: &BodyHir, e: ExprId) -> Option<String> {
    match b.exprs().get(unwrap_group(b, e))? {
        HirExpr::Literal(Literal::Str(n) | Literal::RawStr(n)) => {
            decode_literal_string(b.text(*n)?)
        }
        _ => None,
    }
}

pub(crate) fn override_target(
    i: &Inputs,
    owner: OwnerId,
    target: PackageId,
    name: &str,
) -> Option<crate::sema::ResolvedSymbol> {
    let spec = i.specs.get(&target)?;
    let roots = || {
        spec.entry
            .into_iter()
            .chain(spec.exports.values().copied())
            .filter_map(|f| i.scopes.get(&f))
    };
    if let Some(sym) = i.scopes.get(&owner.file)?.resolve(name) {
        let mut public = Vec::new();
        for scope in roots() {
            for binding in scope.public_surface.values() {
                crate::query::collect_binding_owners(binding, &mut public);
            }
        }
        return (sym.kind == ItemKind::Component && public.contains(&sym.owner)).then_some(sym);
    }
    roots().find_map(|scope| {
        scope
            .resolve_public(name)
            .filter(|s| s.kind == ItemKind::Component)
    })
}

pub(super) fn validate(root: PackageId, i: &Inputs) -> Result<(), QueryError> {
    let Some(spec) = i.specs.get(&root) else {
        return Ok(());
    };
    let Some(manifest) = spec.manifest.as_ref() else {
        return Ok(());
    };
    let mut errors = Vec::new();
    let u = i.universe();
    validate_symbols(i, &mut errors);
    if spec.role == crate::PackageRole::App && !spec.projected_library_entry {
        let called = i
            .contracts
            .values()
            .flat_map(|c| c.callees.iter().copied())
            .collect::<BTreeSet<_>>();
        let mut entry_owners = BTreeSet::new();
        if let Some(entry_file) = spec.entry {
            if let Some(snap) = u.snapshot(entry_file) {
                for (_, h) in snap.items().items().iter() {
                    if h.key.kind == ItemKind::Component {
                        entry_owners.insert(OwnerId::new(entry_file, h.key));
                    }
                }
            }
            if let Some(scope) = i.scopes.get(&entry_file) {
                let mut exported = Vec::new();
                for binding in scope.public_surface.values() {
                    crate::query::collect_binding_owners(binding, &mut exported);
                }
                entry_owners.extend(exported);
            }
        }
        for (&o, c) in &i.contracts {
            if c.package != root
                || called.contains(&o)
                || (spec.entry.is_some() && !entry_owners.contains(&o))
            {
                continue;
            }
            if !c.state_scopes.required.is_empty() {
                errors.push(CompilerDiagnostic::error(
                    "E310",
                    u.path(o.file),
                    u.snapshot(o.file).and_then(|s| owner_span(s, o)),
                    format!(
                        "unresolved state_scope in {}: {:?}",
                        c.name, c.state_scopes.required
                    ),
                ));
            }
            if c.wraps.as_ref().is_none_or(|w| w.wire_role.is_none())
                && !c.state_scopes.wire_roles.is_empty()
            {
                errors.push(CompilerDiagnostic::error(
                    "E205",
                    u.path(o.file),
                    u.snapshot(o.file).and_then(|s| owner_span(s, o)),
                    format!(
                        "wrong owner or placement for @wire in {}: {:?}",
                        c.name, c.state_scopes.wire_roles
                    ),
                ));
            }
        }
    }
    let mut targets = BTreeSet::new();
    let mut wires = BTreeSet::new();
    let catalog = manifest.i18n.as_ref().and_then(|m| {
        use crate::model::resources::join_path;
        let read = |file: &str, errors: &mut Vec<CompilerDiagnostic>| {
            let path = join_path(&spec.root, file);
            let Some(text) = spec
                .resources
                .get(file)
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
            else {
                errors.push(CompilerDiagnostic::error(
                    "E606",
                    path,
                    None,
                    "missing or unreadable locale catalog",
                ));
                return None;
            };
            crate::model::i18n::parse_catalog(&path, text)
                .map_err(|d| errors.extend(d))
                .ok()
        };
        let canonical = read(&m.canonical, &mut errors)?;
        let dir = m.canonical.rsplit_once('/').map_or("", |(dir, _)| dir);
        for locale in &m.locales {
            let file = join_path(dir, &format!("{locale}.ftl"));
            if file == m.canonical {
                continue;
            }
            let Some(translated) = read(&file, &mut errors) else {
                continue;
            };
            let path = join_path(&spec.root, &file);
            if !canonical.keys().eq(translated.keys()) {
                errors.push(CompilerDiagnostic::error(
                    "E607",
                    &path,
                    None,
                    format!("locale {locale} does not contain the canonical message keys"),
                ));
            }
            for (key, msg) in translated {
                if canonical
                    .get(&key)
                    .is_some_and(|base| !base.same_signature(&msg))
                {
                    errors.push(CompilerDiagnostic::error(
                        "E607",
                        &path,
                        Some(msg.span),
                        format!(
                            "translation of {key} does not match the canonical message signature"
                        ),
                    ));
                }
            }
        }
        Some(canonical)
    });
    for &file in spec.files.keys() {
        let Some(snap) = u.snapshot(file) else {
            continue;
        };
        let path = u.path(file);
        if let Some(table) = i.tables.get(&file) {
            for (owner, m) in table.host_members(snap) {
                if !m.reserve_wire(owner, &mut wires) {
                    errors.push(CompilerDiagnostic::error(
                        "E207",
                        path,
                        owner_span(snap, owner),
                        format!("duplicate host key `{}`", m.host_key),
                    ));
                }
            }
            for (&owner, name) in &table.mod_overrides {
                if spec.role != crate::PackageRole::Mod {
                    errors.push(CompilerDiagnostic::error(
                        "E507",
                        path,
                        owner_span(snap, owner),
                        "only Mods may declare overrides",
                    ));
                    continue;
                }
                let Some(c) = spec
                    .mod_target
                    .and_then(|target| override_target(i, owner, target, name))
                    .and_then(|sym| i.contracts.get(&sym.owner))
                else {
                    errors.push(CompilerDiagnostic::error(
                        "E412",
                        path,
                        owner_span(snap, owner),
                        format!("unknown override target {name}"),
                    ));
                    continue;
                };
                if !targets.insert(c.owner) {
                    errors.push(CompilerDiagnostic::error(
                        "E412",
                        path,
                        owner_span(snap, owner),
                        "duplicate component override",
                    ));
                }
                crate::sema::component::structure::mod_parts(&u, owner, c, &mut errors);
            }
        }
        for (_, h) in snap.items().items().iter() {
            let owner = OwnerId::new(file, h.key);
            let Some((_, _, b)) = u.body(owner) else {
                continue;
            };
            if (spec.role == crate::PackageRole::Mod || owner.local.kind == ItemKind::ModOverride)
                && (b.attachments().values().iter().any(|a| {
                    a.patch.is_some()
                        || matches!(
                            a.kind,
                            AttachmentKind::Directive(
                                fret_syntax::BuiltinDirective::Wire
                                    | fret_syntax::BuiltinDirective::ItemGroup
                            )
                        )
                }) || b
                    .stmts()
                    .iter()
                    .any(|s| matches!(s, HirStmt::StateScope(_) | HirStmt::Wraps(_, Some(_))))
                    || b.exprs().iter().any(|(id, _)| {
                        crate::sema::component::state_receiver(b, id).is_some()
                            && (b.state_receiver(id).is_some()
                                || u.resolve(file, "scope").is_none())
                    }))
            {
                errors.push(CompilerDiagnostic::error(
                    "E507",
                    path,
                    owner_span(snap, owner),
                    "Mods cannot declare wires, state scopes, item groups or inline theme patches",
                ));
            }
            if spec.role == crate::PackageRole::Mod {
                if matches!(
                    owner.local.kind,
                    ItemKind::Component
                        | ItemKind::Directive
                        | ItemKind::Keymap
                        | ItemKind::Action
                        | ItemKind::Bus
                        | ItemKind::Extern
                        | ItemKind::State
                        | ItemKind::Computed
                        | ItemKind::Context
                ) {
                    errors.push(CompilerDiagnostic::error(
                        "E507",
                        path,
                        owner_span(snap, owner),
                        "Mod packages cannot declare components or host data",
                    ));
                }
                if matches!(owner.local.kind, ItemKind::Const | ItemKind::PureAlias)
                    && b.exprs().values().iter().any(|e| match *e {
                        HirExpr::TokenRef(path, 0) => {
                            path.get(b.names())
                                .and_then(|p| p.first())
                                .and_then(|k| b.text(*k))
                                == Some("view")
                        }
                        HirExpr::Call { callee, .. } => {
                            body_path_string(b, callee).as_deref() == Some("t")
                        }
                        HirExpr::HandleRef(_) => true,
                        _ => false,
                    })
                {
                    errors.push(CompilerDiagnostic::error(
                        "E507",
                        path,
                        owner_span(snap, owner),
                        "Mod constants cannot read dynamic data",
                    ));
                }
                if owner.local.kind == ItemKind::Keyframes
                    && b.stmts().iter().any(|s| {
                        matches!(s, HirStmt::Control(Control::Emit | Control::WriteIntent, _))
                    })
                {
                    errors.push(CompilerDiagnostic::error(
                        "E504",
                        path,
                        owner_span(snap, owner),
                        "Mod keyframes cannot emit actions",
                    ));
                }
            }
            if spec.role == crate::PackageRole::Library {
                check_abi(&u, owner, b, &mut errors);
            }
            let mut error = |e, code, msg: String| {
                errors.push(CompilerDiagnostic::error(
                    code,
                    path,
                    checked_span(snap, owner, e),
                    msg,
                ))
            };
            for (_, node) in b.nodes().iter() {
                for s in crate::sema::component::structure::node_items(b, node) {
                    if let HirStmt::Attr(id) = s
                        && let Some(HirAttr::Property(key, e)) = b.attrs().get(id)
                        && let Some(value) = string(b, *e)
                    {
                        match key.and_then(|n| b.text(n)) {
                            Some("font_family") if !manifest.font_families.contains_key(&value) => {
                                error(
                                    *e,
                                    "E605",
                                    format!(
                                        "font family {value} must be declared in [fonts.families]"
                                    ),
                                )
                            }
                            _ => {}
                        }
                    }
                }
            }
            for (id, expr) in b.exprs().iter() {
                let HirExpr::Call { callee, args } = *expr else {
                    continue;
                };
                let Some(name) = body_path_string(b, callee) else {
                    continue;
                };
                if name != "t" {
                    continue;
                }
                let args = args.get(b.args()).unwrap_or_default();
                let Some(HirArg::Value(k)) = args.first() else {
                    continue;
                };
                let Some(key) = string(b, *k) else {
                    continue;
                };
                let Some(msg) = catalog.as_ref().and_then(|c| c.get(&key)) else {
                    error(
                        *k,
                        "E607",
                        format!("localization key `{key}` is missing from the canonical catalog"),
                    );
                    continue;
                };
                let mut vars = BTreeSet::new();
                let mut inline = BTreeSet::new();
                for a in args.iter().skip(1) {
                    if let HirArg::Named(k, e) = *a {
                        let dest = if b.text(k) == Some("args") {
                            &mut vars
                        } else {
                            &mut inline
                        };
                        if let Some(fields) = i
                            .typed
                            .get(&owner)
                            .and_then(|body| body.message_fields.get(&e.index()))
                        {
                            dest.extend(fields.iter().cloned());
                            continue;
                        }
                        let Some(HirExpr::Record(fields)) = b.exprs().get(unwrap_group(b, e))
                        else {
                            continue;
                        };
                        for f in fields.get(b.args()).unwrap_or_default() {
                            if let HirArg::Named(n, _) = *f
                                && let Some(n) = b.text(n)
                            {
                                dest.insert(n.to_owned());
                            }
                        }
                    }
                }
                if !vars.is_disjoint(&inline)
                    || !msg.inline.is_subset(&inline)
                    || !msg.selectors.is_subset(&vars)
                    || !vars.union(&inline).eq(msg.variables.union(&msg.inline))
                {
                    error(
                        id,
                        "E607",
                        format!("arguments do not match canonical message {key}"),
                    );
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        if let Some(lib) = i.libraries.get(&root) {
            errors.extend(lib.diagnostics.iter().cloned());
        }
        crate::sema::sort_dedup_diagnostics(&mut errors);
        Err(QueryError::PackageLoad(errors))
    }
}

fn validate_symbols(i: &Inputs, errors: &mut Vec<CompilerDiagnostic>) {
    let mut versions = BTreeMap::new();
    for (_, spec) in i.ordered_specs() {
        let Some(m) = spec.manifest.as_ref() else {
            continue;
        };
        let mut hashes = BTreeMap::new();
        for (subpath, file) in &spec.exports {
            if let Some(scope) = i.scopes.get(file) {
                for name in scope.public_surface.keys() {
                    let major = m.version[0];
                    let previous = versions.entry((&spec.name, subpath, name)).or_insert(major);
                    if *previous != major {
                        let detail = format!(
                            "package {} has incompatible major versions {previous} and {major} exporting {subpath}::{name}",
                            spec.name
                        );
                        errors.push(CompilerDiagnostic::error(
                            "E615",
                            crate::model::resources::join_path(&spec.root, "fret.toml"),
                            None,
                            detail,
                        ));
                    }
                }
            }
        }
        for file in spec.files.keys() {
            if let Some(scope) = i.scopes.get(file)
                && let Some(path) = i.paths.get(file)
            {
                let relative = path
                    .strip_prefix(&spec.root)
                    .unwrap_or(path)
                    .trim_start_matches('/');
                for name in scope.package_surface.keys() {
                    let qualified = format!("{relative}::{name}");
                    let digest = crate::blake3_64(qualified.as_bytes());
                    if let Some(prev) = hashes.insert(digest, qualified.clone())
                        && prev != qualified
                    {
                        errors.push(CompilerDiagnostic::error("E616",path,None,format!("exported symbols {prev} and {qualified} have the same BLAKE3_64 hash")));
                    }
                }
            }
        }
    }
}

fn check_abi(
    u: &crate::sema::SemaUniverse<'_>,
    owner: OwnerId,
    b: &BodyHir,
    errors: &mut Vec<CompilerDiagnostic>,
) {
    let Some((snap, item, _)) = u.body(owner) else {
        return;
    };
    let name = snap
        .items()
        .binders(item)
        .and_then(|bs| bs.first())
        .and_then(|x| snap.items().text(x.name))
        .unwrap_or_default();
    let mut depths = BTreeMap::new();
    let mut max_depth = 0;
    let mut costs = BTreeMap::new();
    for (e, x) in b.exprs().iter() {
        let depth = |e: &ExprId| depths.get(e).copied().unwrap_or(0usize);
        let d = match x {
            HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => 1 + depth(cond).max(depth(then_expr)).max(depth(else_expr)),
            HirExpr::Group(e) | HirExpr::Unary { expr: e, .. } => depth(e),
            HirExpr::Binary { lhs, rhs, .. } => depth(lhs).max(depth(rhs)),
            _ => 0,
        };
        depths.insert(e, d);
        max_depth = max_depth.max(d);
        let cost = match x {
            HirExpr::FmtString(args) => args
                .get(b.args())
                .unwrap_or_default()
                .iter()
                .map(|a| match a {
                    HirArg::Interpolate(e, _) => 1 + costs.get(e).copied().unwrap_or(1usize),
                    _ => 1,
                })
                .sum(),
            HirExpr::Call { callee, .. } => body_path_string(b, *callee)
                .and_then(|n| u.resolve(owner.file, &n))
                .filter(|s| s.kind == ItemKind::Fn)
                .and_then(|s| u.body(s.owner))
                .and_then(|(_, _, f)| {
                    f.exprs()
                        .values()
                        .iter()
                        .filter_map(|x| {
                            if let HirExpr::FmtString(args) = x {
                                Some(args.len() * 2)
                            } else {
                                None
                            }
                        })
                        .max()
                })
                .unwrap_or(1),
            _ => 1,
        };
        costs.insert(e, cost);
        if cost > 256 {
            errors.push(CompilerDiagnostic::error(
                "E611",
                u.path(owner.file),
                owner_span(snap, owner),
                format!("{name} exceeds the 256-operation inline expression budget"),
            ));
            return;
        }
    }
    if matches!(
        b.root().kind,
        ItemKind::Fn | ItemKind::Const | ItemKind::PureAlias
    ) && max_depth > 16
    {
        errors.push(CompilerDiagnostic::error(
            "E611",
            u.path(owner.file),
            owner_span(snap, owner).map(|(start, end)| {
                (
                    start,
                    b.exprs()
                        .iter()
                        .filter_map(|(id, _)| checked_span(snap, owner, id).map(|r| r.1))
                        .max()
                        .unwrap_or(end),
                )
            }),
            format!("{name} exceeds the branch depth limit of 16"),
        ));
    }
}
