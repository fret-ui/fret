//! Token schema resolution, slot checks and theme inheritance with overrides.

use super::constants::ConstJob;
use super::*;

impl<'a> HirResolver<'a> {
    pub(super) fn check_slot_expr(
        &mut self,
        owner: OwnerId,
        expr: ExprId,
        expected: TypeId,
    ) -> bool {
        if let Some(valid) = self.slot_checks.get(&(owner, expr)) {
            return *valid;
        }
        let valid = crate::sema::expr::valid_token_expr(
            self.universe,
            owner,
            expr,
            &self.types,
            expected,
            &mut self.diagnostics,
        );
        if !valid {
            let label = self.types.label(expected);
            self.error_at(
                owner,
                expr,
                "E413",
                format!("invalid token value for {label}"),
            );
        }
        self.slot_checks.insert((owner, expr), valid);
        valid
    }

    pub(super) fn resolve_slot_type_hint(
        &mut self,
        schema_owner: OwnerId,
        ty_handle: Handle<HirType>,
    ) -> Option<TypeId> {
        let (_, _, body) = self.universe.body(schema_owner)?;
        self.resolve_hir_type(schema_owner, body, ty_handle, &TypeSubst::new())
            .ok()
    }

    pub(super) fn find_token_slot_in_schema(
        &self,
        schema_owner: OwnerId,
        target_key: &str,
    ) -> Option<(Handle<HirType>, ExprId)> {
        let (_, _, body) = self.universe.body(schema_owner)?;
        let mut fields = BTreeMap::new();
        collect_token_fields(body, body.root().fields, "", &mut fields);
        fields.get(target_key).copied()
    }

    pub(super) fn resolve_tokens_schema(
        &mut self,
        owner: OwnerId,
        visibility: Visibility,
        items: &ItemTree,
        item_id: ItemId,
        body: &BodyHir,
    ) -> TokenSchemaSummary {
        let binders = items.binders(item_id).unwrap_or_default();
        let name = binders
            .first()
            .and_then(|b| items.text(b.name))
            .unwrap_or_default()
            .to_owned();
        let alias = binders
            .get(1)
            .and_then(|b| items.text(b.name))
            .map(str::to_owned);
        if matches!(name.as_str(), "view" | "env")
            || matches!(alias.as_deref(), Some("view" | "env"))
        {
            self.error_owner(owner, "E409", "the view and env schemas are reserved");
        }
        let mut raw_fields = Vec::new();
        visit_group_fields(
            body,
            body.root().fields,
            "",
            Declaration::Token,
            |path, fields, expr| {
                if let Some(ty) = fields.iter().find_map(type_handle) {
                    raw_fields.push((path, (ty, expr)));
                }
            },
        );
        let mut slots = BTreeMap::new();
        for (path, (ty_handle, expr_id)) in raw_fields {
            let ty = self.resolve_hir_type_reported(owner, body, ty_handle, &TypeSubst::new());
            self.check_slot_expr(owner, expr_id, ty);
            if !self.is_allowed_token_type(ty) {
                self.error_at(
                    owner,
                    ty_handle,
                    "E413",
                    "token slot type is not in the frozen allowlist",
                );
                continue;
            }
            // Only the first declaration is addressable by path. Evaluate
            // shadowed occurrences directly, without consulting the slot cache.
            if let std::collections::btree_map::Entry::Vacant(entry) = slots.entry(path.clone()) {
                let value = self.eval_token_slot(owner, &path, Some((owner, expr_id)));
                entry.insert(TokenSlotSummary {
                    ty,
                    path,
                    ty_label: self.types.label(ty),
                    value,
                });
            } else {
                self.eval_constant(ConstJob::Slot(owner, ty_handle, owner, expr_id));
            }
        }
        TokenSchemaSummary {
            owner: Some(owner),
            name,
            alias,
            visibility: Some(visibility),
            slots,
        }
    }

    fn is_allowed_token_type(&self, ty: TypeId) -> bool {
        if self.types.is_indeterminate(ty) {
            return true;
        }
        if self.types.is_option(ty) {
            return false;
        }
        match self.types.get(ty) {
            TypeKind::Primitive(
                PrimitiveType::Bool
                | PrimitiveType::Int
                | PrimitiveType::U64
                | PrimitiveType::Number
                | PrimitiveType::Ratio
                | PrimitiveType::RatioScale
                | PrimitiveType::Length
                | PrimitiveType::NonPercentLength
                | PrimitiveType::Angle
                | PrimitiveType::Duration
                | PrimitiveType::Color
                | PrimitiveType::String
                | PrimitiveType::Size
                | PrimitiveType::AssetIcon
                | PrimitiveType::AssetImage
                | PrimitiveType::AssetCue
                | PrimitiveType::AssetFont
                | PrimitiveType::AssetCursor,
            ) => true,
            TypeKind::Nominal(def) => {
                (def.kind == NominalKind::Struct && def.name == "TextStyle")
                    || (matches!(def.kind, NominalKind::Enum | NominalKind::PreludeEnum)
                        && def.members.iter().all(|(_, p)| p.is_none()))
            }
            _ => false,
        }
    }

    pub(super) fn resolve_theme_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> ThemeSummary {
        let (schema_name, base_name, is_high_contrast) = extract_theme_header(body);
        let mut summary = ThemeSummary {
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            schema_owner: None,
            schema_name: schema_name.clone(),
            base_theme: None,
            is_high_contrast,
            values: BTreeMap::new(),
            affected: BTreeSet::new(),
            explicit_overrides: BTreeSet::new(),
        };
        if matches!(schema_name.as_str(), "view" | "env") {
            self.error_owner(owner, "E409", "built-in host schemas cannot be themed");
            return summary;
        }
        let Some(schema_sym) = self
            .universe
            .resolve(owner.file, &schema_name)
            .filter(|s| s.kind == ItemKind::Tokens)
        else {
            self.error_owner(
                owner,
                "E413",
                format!("unknown token schema `{schema_name}`"),
            );
            return summary;
        };
        let schema_owner = schema_sym.owner;
        summary.schema_owner = Some(schema_owner);

        // Walk `extends` inheritance chain with cycle & same-schema verification.
        let mut chain = vec![owner];
        let mut seen = BTreeSet::from([owner]);
        let mut cur_base = base_name;
        let mut cur_file = owner.file;
        while let Some(base) = cur_base.take() {
            let Some(base_sym) = self
                .universe
                .resolve(cur_file, &base)
                .filter(|s| s.kind == ItemKind::Theme)
            else {
                self.error_owner(owner, "E409", format!("unknown base theme `{base}`"));
                return summary;
            };
            if summary.base_theme.is_none() {
                summary.base_theme = Some(base_sym.owner);
            }
            if !seen.insert(base_sym.owner) {
                self.error_owner(owner, "E409", "cyclic theme inheritance");
                return summary;
            }
            let Some((_, _, base_body)) = self.universe.body(base_sym.owner) else {
                break;
            };
            let (anc_schema, next_base, anc_hc) = extract_theme_header(base_body);
            summary.is_high_contrast |= anc_hc;
            let anc_schema_owner = self
                .universe
                .resolve(base_sym.owner.file, &anc_schema)
                .filter(|s| s.kind == ItemKind::Tokens)
                .map(|s| s.owner);
            if anc_schema_owner != Some(schema_owner) {
                self.error_owner(
                    base_sym.owner,
                    "E409",
                    "theme inheritance requires the same schema",
                );
                return summary;
            }
            chain.push(base_sym.owner);
            cur_file = base_sym.owner.file;
            cur_base = next_base;
        }

        let mut schema_keys = BTreeMap::new();
        if let Some((_, _, schema_body)) = self.universe.body(schema_owner) {
            collect_token_fields(schema_body, schema_body.root().fields, "", &mut schema_keys);
        }

        let mut overlay = BTreeMap::new();
        let mut duplicates = Vec::new();
        for theme_owner in chain.into_iter().rev() {
            if let Some((_, _, theme_body)) = self.universe.body(theme_owner) {
                let mut fields = Vec::new();
                visit_group_fields(
                    theme_body,
                    theme_body.root().fields,
                    "",
                    Declaration::Theme,
                    |path, _, expr| fields.push((path, expr)),
                );
                let mut layer = BTreeMap::new();
                for (key, expr_id) in fields {
                    if let Some(&(handle, _)) = schema_keys.get(&key) {
                        if theme_owner == owner
                            && let Some(ty) = self.resolve_slot_type_hint(schema_owner, handle)
                        {
                            self.check_slot_expr(owner, expr_id, ty);
                        }
                        summary.explicit_overrides.insert(key.clone());
                        if let std::collections::btree_map::Entry::Vacant(entry) = layer.entry(key)
                        {
                            entry.insert((theme_owner, expr_id));
                        } else if theme_owner == owner {
                            duplicates.push((handle, expr_id));
                        }
                    } else {
                        self.error_at(
                            theme_owner,
                            expr_id,
                            "E413",
                            format!("theme overrides unknown token `{key}`"),
                        );
                    }
                }
                overlay.extend(layer);
            }
        }

        let prev_overlay = self.token_overlay.replace((schema_owner, overlay));
        for (handle, expr) in duplicates {
            self.eval_constant(ConstJob::Slot(schema_owner, handle, owner, expr));
        }
        for key in schema_keys.keys() {
            self.overlay_read = false;
            if let Some(val) = self.eval_token_slot(schema_owner, key, None) {
                summary.values.insert(key.clone(), val);
                if self.overlay_read {
                    summary.affected.insert(key.clone());
                }
            }
        }
        self.token_overlay = prev_overlay;
        summary
    }
}

// Token declarations and theme overrides share the same group grammar. Restore
// the prefix on exit so siblings only pay for their own path segment.
fn visit_group_fields(
    body: &BodyHir,
    block: crate::hir::Block,
    prefix: &str,
    field: Declaration,
    mut visit: impl FnMut(String, &[HirStmt], ExprId),
) {
    let mut path = prefix.to_owned();
    let mut items = body.block(block).unwrap_or_default().iter();
    let mut parents = Vec::new();
    loop {
        let Some(&stmt) = items.next() else {
            let Some((rest, len)) = parents.pop() else {
                break;
            };
            items = rest;
            path.truncate(len);
            continue;
        };
        let HirStmt::Declare(kind, child) = stmt else {
            continue;
        };
        if kind != field && kind != Declaration::Group {
            continue;
        }
        let fields = body.block(child).unwrap_or_default();
        let Some(key) = fields.iter().find_map(|s| match *s {
            HirStmt::Label(sym) | HirStmt::Binder(sym) => body.text(sym).map(token_key_segment),
            _ => None,
        }) else {
            continue;
        };
        if kind == Declaration::Group {
            parents.push((items, path.len()));
            path.push_str(&key);
            items = fields.iter();
        } else if let Some(expr) = fields.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        }) {
            visit(format!("{path}{key}"), fields, expr);
        }
    }
}

/// Flattens nested token fields into paths with their types and values.
pub(crate) fn collect_token_fields(
    body: &BodyHir,
    block: crate::hir::Block,
    prefix: &str,
    out: &mut BTreeMap<String, (Handle<HirType>, ExprId)>,
) {
    visit_group_fields(
        body,
        block,
        prefix,
        Declaration::Token,
        |path, fields, expr| {
            if let Some(ty) = fields.iter().find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            }) {
                out.entry(path).or_insert((ty, expr));
            }
        },
    );
}

fn extract_theme_header(body: &BodyHir) -> (String, Option<String>, bool) {
    let mut names = Vec::new();
    let mut is_high_contrast = false;
    for stmt in body.block(body.root().fields).unwrap_or_default() {
        match *stmt {
            HirStmt::Label(sym) => {
                if body.text(sym) == Some("high_contrast") {
                    is_high_contrast = true;
                }
            }
            HirStmt::Binder(sym) => {
                if let Some(text) = body.text(sym) {
                    names.push(text.to_owned());
                }
            }
            HirStmt::Expr(e) => {
                if let Some(path) = body_path_string(body, e) {
                    names.push(path);
                }
            }
            _ => {}
        }
    }
    // names[0] = theme name, names[1] = schema name, names[2] = optional base theme
    let schema = names.get(1).cloned().unwrap_or_default();
    let base = names.get(2).cloned();
    (schema, base, is_high_contrast)
}
