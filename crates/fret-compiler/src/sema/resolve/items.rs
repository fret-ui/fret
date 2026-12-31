//! Module item table construction and declaration summaries for types, functions and host bindings.

use super::skins::collect_keyframes_caps;
use super::*;

impl<'a> HirResolver<'a> {
    /// Resolves all non-component item declarations in `file` into a [`ModuleItemTable`].
    pub fn build_module_item_table(&mut self, file: FileId, package: PackageId) -> ModuleItemTable {
        let mut table = ModuleItemTable {
            file,
            package,
            ..ModuleItemTable::default()
        };
        let Some(snapshot) = self.universe.snapshot(file) else {
            return table;
        };
        let items = snapshot.items();
        let hir = snapshot.hir();

        // Pass 1: tokens schemas first so themes and consts can query them.
        for (id, header) in items.items().iter() {
            let owner = OwnerId::new(file, header.key);
            if header.key.kind != ItemKind::Component
                && let Some(body) = hir.body(id)
            {
                self.check_declarations(owner, body);
            }
        }
        for (id, header) in items.items().iter() {
            let owner = OwnerId::new(file, header.key);
            if header.key.kind == ItemKind::Tokens
                && let Some(body) = hir.body(id)
            {
                let summary = self.resolve_tokens_schema(owner, header.visibility, items, id, body);
                table.tokens.insert(owner, summary);
            }
        }

        // Pass 2: themes, structs, enums, aliases, consts, fns, contexts, skins, bus/extern/action, etc.
        for (id, header) in items.items().iter() {
            let owner = OwnerId::new(file, header.key);
            let Some(body) = hir.body(id) else {
                continue;
            };
            let name = items.name(id).unwrap_or_default().to_owned();
            match header.key.kind {
                ItemKind::Struct => {
                    let s = self.resolve_struct_summary(owner, &name, header.visibility, body);
                    table.structs.insert(owner, s);
                }
                ItemKind::Enum => {
                    let e = self.resolve_enum_summary(owner, &name, header.visibility, body);
                    table.enums.insert(owner, e);
                }
                ItemKind::TypeAlias => {
                    let a = self.resolve_type_alias_summary(owner, &name, header.visibility, body);
                    table.type_aliases.insert(owner, a);
                }
                ItemKind::Const => {
                    let c = self.resolve_const_summary(owner, &name, header.visibility, body);
                    table.consts.insert(owner, c);
                }
                ItemKind::Fn => {
                    let f = self.resolve_fn_summary(owner, &name, header.visibility, body);
                    table.functions.insert(owner, f);
                }
                ItemKind::Context => {
                    let stmts = body.block(body.root().fields).unwrap_or_default();
                    let ty = stmts
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })
                        .map(|t| self.resolve_hir_type_reported(owner, body, t, &TypeSubst::new()))
                        .unwrap_or_else(|| self.types.unknown());
                    let has_default = stmts.iter().any(|s| matches!(s, HirStmt::Expr(_)));
                    table
                        .contexts
                        .insert(owner, (name, self.types.label(ty), has_default));
                }
                ItemKind::Theme => {
                    let t = self.resolve_theme_summary(owner, &name, header.visibility, body);
                    table.themes.insert(owner, t);
                }
                ItemKind::Skin => {
                    let s = self.resolve_skin_summary(owner, &name, header.visibility, body);
                    table.skins.insert(owner, s);
                }
                ItemKind::Keyframes => {
                    let mut caps = 0;
                    collect_keyframes_caps(body, body.root().fields, &mut caps);
                    table
                        .keyframe_caps
                        .insert(owner, (caps, body.fingerprint()));
                    table.keyframes.insert(owner, name);
                }
                ItemKind::State | ItemKind::Computed | ItemKind::PureAlias => {
                    let stmts = body.block(body.root().fields).unwrap_or_default();
                    let annotation = stmts.iter().find_map(|s| match *s {
                        HirStmt::Type(t) => Some(t),
                        _ => None,
                    });
                    let ty = if let Some(t) = annotation {
                        self.resolve_hir_type_reported(owner, body, t, &TypeSubst::new())
                    } else {
                        crate::sema::expr::infer_initializer(self.universe, owner, &mut self.types)
                    };
                    table
                        .values
                        .insert(owner, (self.types.label(ty), body.fingerprint()));
                }
                ItemKind::Keymap => {
                    table.keymaps.insert(owner, name);
                }
                ItemKind::ModOverride => {
                    let target = body
                        .block(body.root().fields)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Expr(e) => body_path_string(body, e),
                            HirStmt::Binder(sym) => body.text(sym).map(str::to_owned),
                            _ => None,
                        })
                        .unwrap_or(name);
                    table.mod_overrides.insert(owner, target);
                }
                ItemKind::Extern => {
                    let (m, ty) =
                        self.resolve_extern_summary(owner, None, body, body.root().fields);
                    if header.visibility == Visibility::Public
                        && (!m.readonly
                            || !matches!(
                                self.types.get(self.types.strip_option(ty)),
                                TypeKind::KeyedTable(..)
                            ))
                    {
                        self.error_owner(
                            owner,
                            "E109",
                            "only read-only keyed tables may be exported publicly",
                        );
                    }
                    table.externs.insert(owner, m);
                }
                ItemKind::Action => {
                    let m = self.resolve_action_summary(owner, None, body, body.root().fields);
                    table.actions.insert(owner, m);
                }
                ItemKind::Bus => {
                    if header.visibility == Visibility::Public {
                        self.error_owner(owner, "E109", "a bus may only be package-visible");
                    }
                    let bus_name = name;
                    for stmt in body.block(body.root().fields).unwrap_or_default() {
                        match *stmt {
                            HirStmt::Declare(Declaration::Extern, b) => {
                                let (m, _) =
                                    self.resolve_extern_summary(owner, Some(&bus_name), body, b);
                                if table
                                    .bus_members
                                    .insert((owner, m.name.clone()), m)
                                    .is_some()
                                {
                                    self.error_owner(owner, "E207", "duplicate bus member");
                                }
                            }
                            HirStmt::Declare(Declaration::Action, b) => {
                                let m =
                                    self.resolve_action_summary(owner, Some(&bus_name), body, b);
                                if table
                                    .bus_members
                                    .insert((owner, m.name.clone()), m)
                                    .is_some()
                                {
                                    self.error_owner(owner, "E207", "duplicate bus member");
                                }
                            }
                            _ => {}
                        }
                    }
                }
                ItemKind::Component
                | ItemKind::Tokens
                | ItemKind::Directive
                | ItemKind::Import
                | ItemKind::Reexport
                | ItemKind::Error => {}
            }
        }

        let mut wires = BTreeSet::new();
        for (owner, m) in table.host_members(snapshot) {
            if !m.reserve_wire(owner, &mut wires) {
                self.error_owner(
                    owner,
                    "E207",
                    format!("duplicate host key `{}`", m.host_key),
                );
            }
        }
        // Keep the declaration projection independent of private expression temporaries.
        let subst = TypeSubst::new();
        for ty in table.consts.values_mut().map(|c| &mut c.ty).chain(
            table
                .tokens
                .values_mut()
                .flat_map(|s| s.slots.values_mut().map(|slot| &mut slot.ty)),
        ) {
            *ty = table.types.import(&self.types, *ty, &subst);
        }
        table.diagnostics = std::mem::take(&mut self.diagnostics);
        table
    }

    fn resolve_struct_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> StructSummary {
        let type_parameters = extract_type_params(body);
        let subst = schema_subst(&mut self.types, owner, &type_parameters);
        let mut fields = Vec::new();
        for stmt in body.block(body.root().fields).unwrap_or_default() {
            if let HirStmt::Declare(Declaration::Field, fblock) = *stmt {
                let fstmts = body.block(fblock).unwrap_or_default();
                let fname = fstmts
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Label(n) | HirStmt::Binder(n) => body.text(n).map(str::to_owned),
                        _ => None,
                    })
                    .unwrap_or_default();
                let ty_handle = fstmts.iter().find_map(|s| match *s {
                    HirStmt::Type(t) => Some(t),
                    _ => None,
                });
                let has_default = fstmts.iter().any(|s| matches!(s, HirStmt::Expr(_)));
                let (ty, non_percent) = match ty_handle {
                    Some(t) => (
                        self.resolve_hir_type_reported(owner, body, t, &subst),
                        self.is_non_percent_hir_type(owner.file, body, t),
                    ),
                    None => (self.types.unknown(), false),
                };
                fields.push(StructFieldSummary {
                    name: fname,
                    ty_label: self.types.label(ty),
                    has_default,
                    non_percent,
                });
            }
        }
        StructSummary {
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            type_parameters,
            fields,
        }
    }

    fn resolve_enum_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> EnumSummary {
        let type_parameters = extract_type_params(body);
        let subst = schema_subst(&mut self.types, owner, &type_parameters);
        let mut variants = Vec::new();
        for stmt in body.block(body.root().fields).unwrap_or_default() {
            if let HirStmt::Declare(Declaration::EnumCase, cblock) = *stmt {
                let cstmts = body.block(cblock).unwrap_or_default();
                let cname = cstmts
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Binder(n) | HirStmt::Label(n) => body.text(n).map(str::to_owned),
                        _ => None,
                    })
                    .unwrap_or_default();
                let payload = self
                    .resolve_payload_type(owner, body, cstmts, &subst)
                    .map(|ty| self.types.label(ty));
                variants.push((cname, payload));
            }
        }
        EnumSummary {
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            type_parameters,
            variants,
        }
    }

    fn resolve_type_alias_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> TypeAliasSummary {
        let type_parameters = extract_type_params(body);
        let subst = schema_subst(&mut self.types, owner, &type_parameters);
        let ty_handle = body
            .block(body.root().fields)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            });
        let (ty, non_percent) = match ty_handle {
            Some(t) => (
                self.resolve_hir_type_reported(owner, body, t, &subst),
                self.is_non_percent_hir_type(owner.file, body, t),
            ),
            None => (self.types.unknown(), false),
        };
        TypeAliasSummary {
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            type_parameters,
            target_label: self.types.label(ty),
            non_percent,
        }
    }

    fn resolve_const_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> ConstSummary {
        let stmts = body.block(body.root().fields).unwrap_or_default();
        let ty_handle = stmts.iter().find_map(|s| match *s {
            HirStmt::Type(t) => Some(t),
            _ => None,
        });
        let ty = ty_handle
            .map(|t| self.resolve_hir_type_reported(owner, body, t, &TypeSubst::new()))
            .unwrap_or_else(|| self.types.unknown());
        let value = self.eval_const_item(owner);
        ConstSummary {
            ty,
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            ty_label: self.types.label(ty),
            value,
        }
    }

    fn resolve_fn_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> FnSummary {
        let type_parameters = extract_type_params(body);
        let subst = schema_subst(&mut self.types, owner, &type_parameters);
        let mut parameters = Vec::new();
        for param in extract_fn_params(body) {
            let pname = body.text(param.name).unwrap_or_default().to_owned();
            let ty = param
                .ty
                .map(|t| self.resolve_hir_type_reported(owner, body, t, &subst))
                .unwrap_or_else(|| self.types.unknown());
            parameters.push(FnParamSummary {
                name: pname,
                ty_label: self.types.label(ty),
                direction: ParameterDirection::In,
                has_default: param.default.is_some(),
            });
        }
        let return_ty = body
            .block(body.root().fields)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .map(|t| self.resolve_hir_type_reported(owner, body, t, &subst))
            .unwrap_or_else(|| self.types.unknown());
        FnSummary {
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            type_parameters,
            parameters,
            return_type_label: self.types.label(return_ty),
        }
    }

    fn resolve_extern_summary(
        &mut self,
        owner: OwnerId,
        bus_name: Option<&str>,
        body: &BodyHir,
        block: crate::hir::Block,
    ) -> (BusMemberSummary, TypeId) {
        let stmts = body.block(block).unwrap_or_default();
        let name = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Binder(sym) => body.text(sym).map(str::to_owned),
                _ => None,
            })
            .unwrap_or_default();
        let explicit_host = stmts.iter().find_map(|s| match *s {
            HirStmt::HostBinding(sym) => body.text(sym).and_then(decode_literal_string),
            _ => None,
        });
        let readonly = stmts
            .iter()
            .any(|s| matches!(*s, HirStmt::Modifier(sym) if body.text(sym) == Some("readonly")));
        let ty = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .map(|t| self.resolve_hir_type_reported(owner, body, t, &TypeSubst::new()))
            .unwrap_or_else(|| self.types.unknown());
        let host_key = explicit_host.unwrap_or_else(|| canonical_bus_wire_key(bus_name, &name));
        (
            BusMemberSummary {
                name,
                is_action: false,
                host_key,
                ty_label: Some(self.types.label(ty)),
                readonly,
            },
            ty,
        )
    }

    fn resolve_action_summary(
        &mut self,
        owner: OwnerId,
        bus_name: Option<&str>,
        body: &BodyHir,
        block: crate::hir::Block,
    ) -> BusMemberSummary {
        let stmts = body.block(block).unwrap_or_default();
        let name = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Binder(sym) => body.text(sym).map(str::to_owned),
                _ => None,
            })
            .unwrap_or_default();
        let explicit_host = stmts.iter().find_map(|s| match *s {
            HirStmt::HostBinding(sym) => body.text(sym).and_then(decode_literal_string),
            _ => None,
        });
        let payload = self.resolve_payload_type(owner, body, stmts, &TypeSubst::new());
        let host_key = explicit_host.unwrap_or_else(|| canonical_bus_wire_key(bus_name, &name));
        BusMemberSummary {
            name,
            is_action: true,
            host_key,
            ty_label: payload.map(|t| self.types.label(t)),
            readonly: false,
        }
    }
}

fn canonical_bus_wire_key(bus_name: Option<&str>, member: &str) -> String {
    let Some(bus) = bus_name else {
        return member.to_owned();
    };
    let mut key = String::new();
    let mut previous = None;
    let mut letters = bus.bytes().peekable();
    while let Some(letter) = letters.next() {
        if letter.is_ascii_uppercase()
            && previous.is_some_and(|prev: u8| {
                !prev.is_ascii_uppercase() || letters.peek().is_some_and(u8::is_ascii_lowercase)
            })
        {
            key.push('_');
        }
        key.push(char::from(letter.to_ascii_lowercase()));
        previous = Some(letter);
    }
    key.push('.');
    key.push_str(member);
    key
}
