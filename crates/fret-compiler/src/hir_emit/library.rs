//! Complete library metadata using the same resolved resource paths and typed
//! declaration identities as the bundle.
use super::*;
use crate::{
    Blake3Hasher, LibraryParameter, LibrarySymbol, ParameterDirection, PublicInterfaceModel,
    PublicType, library_api::DependencyIdentity, public_interface::digest_hex,
};

pub(crate) fn library_interface(inputs: &Inputs, root: PackageId) -> PublicInterfaceModel {
    let mut model = PublicInterfaceModel::from_hir(inputs, root);
    let universe = inputs.universe();
    let mut resolver = HirResolver::new(&universe);
    let mut instances = BTreeMap::from([(root, (0, model.package.clone()))]);
    let mut queue = std::collections::VecDeque::from([root]);
    while let Some(pkg) = queue.pop_front() {
        let Some(spec) = inputs.specs.get(&pkg) else {
            continue;
        };
        let Some((_, parent)) = instances.get(&pkg).cloned() else {
            continue;
        };
        for (name, &dep) in &spec.dependencies {
            let index = instances.len();
            if let std::collections::btree_map::Entry::Vacant(entry) = instances.entry(dep) {
                let digest =
                    u128::from_be_bytes(crate::blake3_128(format!("{parent}>{name}").as_bytes()));
                entry.insert((index, format!("{name}~{digest:032x}")));
                queue.push_back(dep);
            }
        }
    }
    let mut declarations = BTreeMap::new();
    for (&file, snap) in &inputs.snapshots {
        let Some(pkg) = inputs.scopes.get(&file).map(|scope| scope.package) else {
            continue;
        };
        let Some((index, instance)) = instances.get(&pkg) else {
            continue;
        };
        let Some(spec) = inputs.specs.get(&pkg) else {
            continue;
        };
        let Some(path) = inputs
            .paths
            .get(&file)
            .and_then(|p| p.strip_prefix(&spec.root))
        else {
            continue;
        };
        for (item, header) in snap.items().items().iter() {
            let owner = OwnerId::new(file, header.key);
            if matches!(header.key.kind, ItemKind::Struct | ItemKind::Enum)
                && let Some(name) = snap.items().name(item)
            {
                let identity = format!("{instance}/{}::{name}", path.trim_start_matches('/'));
                let mut hash = Blake3Hasher::new();
                hash.update(identity.as_bytes());
                declarations.insert(owner, (format!("@{}", digest_hex(hash)), identity, *index));
            }
            if header.key.kind != ItemKind::Component {
                continue;
            }
            let Some(range) = snap.item_range(header.key) else {
                continue;
            };
            let Some(component) = model
                .components
                .get_mut(&(file.raw() as usize, range.start))
            else {
                continue;
            };
            let Some(body) = snap.hir().body(item) else {
                continue;
            };
            for param in body.params().values() {
                let Some(expr) = param.default else { continue };
                let Some(p) = body
                    .text(param.name)
                    .and_then(|n| component.parameters.get_mut(n))
                else {
                    continue;
                };
                let Some((prefix, digest)) = p
                    .default_fingerprint
                    .as_deref()
                    .and_then(|v| v.rsplit_once(':'))
                else {
                    continue;
                };
                // A token can fold to a path but its default still depends on
                // the active theme. Keep the symbolic expression fingerprint.
                if digest.ends_with("-expression-only") {
                    continue;
                }
                let mut hash = Blake3Hasher::new();
                let asset = param
                    .ty
                    .and_then(|h| {
                        resolver
                            .resolve_hir_type(owner, body, h, &BTreeMap::new())
                            .ok()
                    })
                    .and_then(|id| resources::asset_type(&resolver.types, id));
                match (
                    resolver.eval_const_expr(owner, body, expr, &BTreeMap::new(), None),
                    asset,
                ) {
                    (Some(V::String(ref raw)), Some(kind)) => {
                        let path = inputs
                            .asset_paths
                            .get(&(pkg, raw.clone(), kind))
                            .unwrap_or(raw);
                        hash.update(b"asset");
                        hash.update(&[kind]);
                        hash_text(&mut hash, instance);
                        hash_text(&mut hash, path);
                    }
                    (Some(V::Enum { .. }), _)
                        if digest == "expression-only"
                            && hash_variant(&mut hash, &resolver, owner, body, expr, 0)
                                .is_some() => {}
                    _ => continue,
                }
                p.default_fingerprint = Some(format!("{prefix}:{}", digest_hex(hash)));
            }
        }
    }
    // Generic definitions may refer back to themselves through a list. Project
    // the fields as references without recursively expanding nominal bodies.
    let missing: BTreeSet<_> = model
        .types
        .nodes
        .values()
        .filter_map(|node| match node {
            PublicType::Nominal { declaration, .. }
                if !model.nominal_types.contains_key(declaration) =>
            {
                Some(declaration.clone())
            }
            _ => None,
        })
        .collect();
    for (&owner, (id, identity, index)) in &declarations {
        if !missing.contains(id) || owner.local.kind != ItemKind::Struct {
            continue;
        }
        let Some((_, _, body)) = universe.body(owner) else {
            continue;
        };
        let params = sema::resolve::extract_type_params(body);
        let subst = sema::resolve::schema_subst(&mut resolver.types, owner, &params);
        let mut fields = BTreeMap::new();
        for &stmt in body.block(body.root().fields).unwrap_or_default() {
            let HirStmt::Declare(Declaration::Field, block) = stmt else {
                continue;
            };
            let mut name = None;
            let mut ty = None;
            let mut has_default = false;
            for &part in body.block(block).unwrap_or_default() {
                match part {
                    HirStmt::Binder(k) | HirStmt::Label(k) => name = body.text(k),
                    HirStmt::Type(t) => ty = Some(t),
                    HirStmt::Expr(_) => has_default = true,
                    _ => (),
                }
            }
            let (Some(name), Some(t)) = (name, ty) else {
                continue;
            };
            let Ok(tid) = resolver.resolve_hir_type(owner, body, t, &subst) else {
                continue;
            };
            let ty = resolver.types.project_public_type(
                tid,
                resolver.is_non_percent_hir_type(owner.file, body, t),
                |o, n| {
                    declarations
                        .get(&o.owner)
                        .map_or_else(|| n.to_owned(), |v| v.0.clone())
                },
                &mut model.types,
            );
            fields.insert(
                name.to_owned(),
                LibraryParameter {
                    ty,
                    direction: ParameterDirection::In,
                    has_default,
                    default_fingerprint: None,
                },
            );
        }
        model.nominal_types.insert(
            id.clone(),
            LibrarySymbol::Struct {
                type_parameters: params.len(),
                fields,
            },
        );
        model.provenance.insert(id.clone(), identity.clone());
        if *index != 0 {
            model.dependency_exports.insert(
                id.clone(),
                DependencyIdentity {
                    owner: *index,
                    bindings: BTreeSet::new(),
                },
            );
        }
    }
    model
}
fn hash_text(hash: &mut Blake3Hasher, text: &str) {
    hash.update(&(text.len() as u64).to_le_bytes());
    hash.update(text.as_bytes());
}

// Const summaries retain the enum tag but can omit named payloads. Walk
// aliases to the constructor and hash names instead of declaration ordinals.
fn hash_variant(
    hash: &mut Blake3Hasher,
    resolver: &HirResolver<'_>,
    owner: OwnerId,
    body: &BodyHir,
    expr: ExprId,
    depth: u8,
) -> Option<()> {
    let mut pending = vec![(owner, body, expr, depth)];
    while let Some((owner, body, expr, depth)) = pending.pop() {
        if depth >= 128 {
            return None;
        }
        let expr = sema::unwrap_group(body, expr);
        let (name, args) = match *body.exprs().get(expr)? {
            HirExpr::DotMember { name, args, .. } => {
                (body.text(name)?.to_owned(), args.get(body.args())?)
            }
            HirExpr::Ident(_) | HirExpr::Path(_) => {
                let path = sema::body_path_string(body, expr)?;
                if let Some(sym) = resolver.universe.resolve(owner.file, &path)
                    && matches!(sym.kind, ItemKind::Const | ItemKind::PureAlias)
                {
                    let (_, _, b) = resolver.universe.body(sym.owner)?;
                    let init = b.block(b.root().fields)?.iter().find_map(|s| match *s {
                        HirStmt::Expr(e) => Some(e),
                        _ => None,
                    })?;
                    pending.push((sym.owner, b, init, depth + 1));
                    continue;
                }
                (path.rsplit_once("::")?.1.to_owned(), &[] as &[HirArg])
            }
            HirExpr::Call { callee, args } => (
                sema::body_path_string(body, callee)?
                    .rsplit_once("::")?
                    .1
                    .to_owned(),
                args.get(body.args())?,
            ),
            _ => return None,
        };
        hash.update(b"enum");
        hash_text(hash, &name);
        hash.update(&[u8::from(!args.is_empty())]);
        if let [HirArg::Value(e)] = args {
            pending.push((owner, body, *e, depth + 1));
            continue;
        }
        if !args.is_empty() {
            hash.update(b"composite");
            hash.update(&(args.len() as u64).to_le_bytes());
            hash.update(b"named");
            for &arg in args {
                let HirArg::Named(k, _) = arg else {
                    return None;
                };
                hash_text(hash, body.text(k)?);
            }
            for &arg in args.iter().rev() {
                let HirArg::Named(_, e) = arg else {
                    return None;
                };
                pending.push((owner, body, e, depth + 1));
            }
        }
    }
    Some(())
}
