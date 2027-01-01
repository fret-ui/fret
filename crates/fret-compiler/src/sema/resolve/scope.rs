//! Lexical and qualified lookup, import resolution and export surfaces.

use super::*;
use crate::hir::ImportSelection;

impl ModuleScope {
    /// Resolves a local or `::`-qualified symbol name from this module's lexical scope.
    ///
    /// Mirrors `LinkedProgram::resolve`, including single-token-schema namespace sugar
    /// (e.g. `$hud.panel` when namespace `hud` exposes exactly one `tokens` schema).
    pub fn resolve(&self, name: &str) -> Option<ResolvedSymbol> {
        self.resolve_in(&self.local, name, true)
    }

    /// Resolves a local or `::`-qualified binding (symbol or namespace).
    pub fn resolve_binding<'a>(&'a self, name: &str) -> Option<&'a ResolvedBinding> {
        let mut segments = name.split("::");
        let first = segments.next()?;
        let mut current = self.local.get(first)?;
        for seg in segments {
            let ResolvedBinding::Namespace(ns) = current else {
                return None;
            };
            current = ns.members.get(seg)?;
        }
        Some(current)
    }

    /// Resolves a public binding through this module's exported surface.
    pub fn resolve_public(&self, name: &str) -> Option<ResolvedSymbol> {
        self.resolve_in(&self.public_surface, name, false)
    }

    fn resolve_in(
        &self,
        root: &BTreeMap<String, ResolvedBinding>,
        name: &str,
        allow_token_ns_sugar: bool,
    ) -> Option<ResolvedSymbol> {
        let mut segments = name.split("::").peekable();
        let first = segments.next()?;
        let mut current = root.get(first)?;
        while let Some(seg) = segments.next() {
            match current {
                ResolvedBinding::Namespace(ns) => {
                    current = ns.members.get(seg)?;
                }
                ResolvedBinding::Symbol(sym)
                    if sym.kind == ItemKind::Bus && segments.peek().is_none() =>
                {
                    if let Some(&member_kind) = self.bus_members.get(&(sym.owner, seg.to_owned())) {
                        return Some(ResolvedSymbol {
                            owner: sym.owner,
                            kind: match member_kind {
                                BusMemberKind::Extern => ItemKind::Extern,
                                BusMemberKind::Action => ItemKind::Action,
                            },
                            package: sym.package,
                            name: sym.name.clone(),
                            bus_member: Some(seg.to_owned()),
                        });
                    }
                    return None;
                }
                ResolvedBinding::Symbol(_) => return None,
            }
        }
        match current {
            ResolvedBinding::Symbol(sym) => Some(sym.clone()),
            ResolvedBinding::Namespace(ns) if allow_token_ns_sugar => {
                // Single visible token schema sugar (e.g. `$hud.panel`).
                let mut found: Option<&ResolvedSymbol> = None;
                for binding in ns.members.values() {
                    if let ResolvedBinding::Symbol(sym) = binding
                        && sym.kind == ItemKind::Tokens
                    {
                        if let Some(prev) = found {
                            if prev.owner != sym.owner {
                                return None;
                            }
                        } else {
                            found = Some(sym);
                        }
                    }
                }
                found.cloned()
            }
            ResolvedBinding::Namespace(_) => None,
        }
    }

    /// True if `sym` is a nominal `enum` declared in a different package than `self.package`.
    pub fn is_external_enum(&self, sym: &ResolvedSymbol) -> bool {
        sym.kind == ItemKind::Enum && sym.package != self.package
    }
}

/// Builds a [`ModuleScope`] purely from `snapshot`'s [`ItemTree`] and [`crate::hir::HirModule`] plus
/// pre-resolved upstream [`ModuleScope`]s.
pub fn build_module_scope(
    file: FileId,
    package: PackageId,
    path_label: &str,
    snapshot: &ModuleSnapshot,
    direct_imports: &BTreeMap<String, FileId>,
    upstream: &BTreeMap<FileId, Arc<ModuleScope>>,
) -> ModuleScope {
    let items = snapshot.items();
    let hir = snapshot.hir();
    let mut scope = ModuleScope {
        file,
        package,
        direct_imports: direct_imports.clone(),
        ..ModuleScope::default()
    };

    let insert_binding =
        |scope: &mut ModuleScope, owner: OwnerId, name: &str, binding: ResolvedBinding| {
            if let Some(previous) = scope.local.get(name) {
                if *previous != binding {
                    scope.diagnostics.push(CompilerDiagnostic::error(
                        "E207",
                        path_label,
                        owner_span(snapshot, owner),
                        format!("duplicate module binding `{name}`"),
                    ));
                }
            } else {
                scope.local.insert(name.to_owned(), binding);
            }
        };
    // 1. Collect all imported bus_members from upstream scopes so cross-module `Bus::member` works.
    for up in upstream.values() {
        scope
            .bus_members
            .extend(up.bus_members.iter().map(|(k, v)| (k.clone(), *v)));
    }

    // 2. Collect local declarations from ItemTree + bus members from BodyHir.
    for (id, header) in items.items().iter() {
        if header.import.is_some() {
            continue;
        }
        let owner = OwnerId::new(file, header.key);
        if header.key.kind == ItemKind::Bus
            && let Some(body) = hir.body(id)
        {
            collect_bus_member_kinds(body, owner, &mut scope.bus_members);
        }
        let binders = items.binders(id).unwrap_or_default();
        let primary = binders
            .first()
            .and_then(|b| items.text(b.name))
            .unwrap_or_default()
            .to_owned();
        for binder in binders {
            let Some(name) = items.text(binder.name) else {
                continue;
            };
            if name.is_empty() || name == "_" {
                continue;
            }
            let sym = ResolvedSymbol {
                owner,
                kind: header.key.kind,
                package,
                name: if primary.is_empty() {
                    name.to_owned()
                } else {
                    primary.clone()
                },
                bus_member: None,
            };
            let binding = ResolvedBinding::Symbol(sym);
            insert_binding(&mut scope, owner, name, binding.clone());
            if header.visibility != Visibility::Private {
                scope
                    .package_surface
                    .insert(name.to_owned(), binding.clone());
            }
            if header.visibility == Visibility::Public {
                scope.public_surface.insert(name.to_owned(), binding);
            }
        }
    }

    // 3. Apply imports & re-exports strictly via ItemTree import specs.
    for (id, header) in items.items().iter() {
        let Some(spec) = items.import(id) else {
            continue;
        };
        let Some(import_path) = items.text(spec.path) else {
            continue;
        };
        let Some(&dep_file) = direct_imports.get(import_path) else {
            continue;
        };
        let Some(target) = upstream.get(&dep_file) else {
            continue;
        };
        let same_package = target.package == package;
        let readable = if same_package {
            &target.package_surface
        } else {
            &target.public_surface
        };
        let is_public = header.visibility == Visibility::Public;
        let is_package_or_pub = header.visibility != Visibility::Private;
        let owner = OwnerId::new(file, header.key);

        match spec.selection {
            ImportSelection::All => {
                for (name, binding) in readable {
                    insert_binding(&mut scope, owner, name, binding.clone());
                    if is_package_or_pub {
                        scope
                            .package_surface
                            .entry(name.clone())
                            .or_insert_with(|| binding.clone());
                    }
                    if is_public && let Some(pub_binding) = target.public_surface.get(name) {
                        scope
                            .public_surface
                            .entry(name.clone())
                            .or_insert_with(|| pub_binding.clone());
                    }
                }
            }
            ImportSelection::Namespace => {
                for binder in items.binders(id).unwrap_or_default() {
                    let Some(alias) = items.text(binder.name) else {
                        continue;
                    };
                    let ns_readable = Arc::new(ResolvedNamespace {
                        file: dep_file,
                        package: target.package,
                        members: readable.clone(),
                    });
                    insert_binding(
                        &mut scope,
                        owner,
                        alias,
                        ResolvedBinding::Namespace(ns_readable.clone()),
                    );
                    if is_package_or_pub {
                        scope
                            .package_surface
                            .insert(alias.to_owned(), ResolvedBinding::Namespace(ns_readable));
                    }
                    if is_public {
                        let ns_public = Arc::new(ResolvedNamespace {
                            file: dep_file,
                            package: target.package,
                            members: target.public_surface.clone(),
                        });
                        scope
                            .public_surface
                            .insert(alias.to_owned(), ResolvedBinding::Namespace(ns_public));
                    }
                }
            }
            ImportSelection::Selective => {
                for binder in items.binders(id).unwrap_or_default() {
                    let Some(local_name) = items.text(binder.name) else {
                        continue;
                    };
                    let imported_name = binder
                        .imported
                        .and_then(|s| items.text(s))
                        .unwrap_or(local_name);
                    if let Some(binding) = readable.get(imported_name) {
                        insert_binding(&mut scope, owner, local_name, binding.clone());
                        if is_package_or_pub {
                            scope
                                .package_surface
                                .insert(local_name.to_owned(), binding.clone());
                        }
                        if is_public {
                            if let Some(pub_binding) = target.public_surface.get(imported_name) {
                                scope
                                    .public_surface
                                    .insert(local_name.to_owned(), pub_binding.clone());
                            } else {
                                scope.diagnostics.push(CompilerDiagnostic::error(
                                    if matches!(binding,ResolvedBinding::Symbol(sym) if sym.kind==ItemKind::Bus){"E109"}else{"E603"},
                                    path_label,
                                    owner_span(snapshot, owner),
                                    format!("cannot re-export non-public symbol `{imported_name}`"),
                                ));
                            }
                        }
                    } else {
                        scope.diagnostics.push(CompilerDiagnostic::error(
                            "E603",
                            path_label,
                            owner_span(snapshot, owner),
                            format!(
                                "imported symbol `{imported_name}` is missing or not visible from `{import_path}`"
                            ),
                        ));
                    }
                }
            }
        }
    }

    scope
}

fn collect_bus_member_kinds(
    body: &BodyHir,
    bus_owner: OwnerId,
    out: &mut BTreeMap<(OwnerId, String), BusMemberKind>,
) {
    let Some(stmts) = body.block(body.root().fields) else {
        return;
    };
    for stmt in stmts {
        match *stmt {
            HirStmt::Declare(Declaration::Extern, block) => {
                if let Some(name) = first_binder_in_block(body, block) {
                    out.insert((bus_owner, name), BusMemberKind::Extern);
                }
            }
            HirStmt::Declare(Declaration::Action, block) => {
                if let Some(name) = first_binder_in_block(body, block) {
                    out.insert((bus_owner, name), BusMemberKind::Action);
                }
            }
            _ => {}
        }
    }
}
