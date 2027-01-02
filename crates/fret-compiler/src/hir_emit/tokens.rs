use super::*;
use crate::model::tokens::{IMPORTED_SCHEMA_ID, TEXT_STYLE_TAG};
use crate::sema::ThemeSummary;

pub(super) fn slot_kind(ty: u16) -> Result<u8> {
    Ok(match ty {
        TY_COLOR_ID => 0,
        TY_LENGTH_ID => 1,
        TY_NUMBER_ID => 2,
        TY_INT_ID => 3,
        TY_RATIO_ID => 4,
        TY_RATIO_SCALE_ID => 5,
        TY_ANGLE_ID => 6,
        TY_DURATION_ID => 7,
        TY_BOOL_ID => 8,
        TY_STRING_ID => 9,
        TY_ASSET_ICON_ID | TY_ASSET_IMAGE_ID | TY_ASSET_CUE_ID | TY_ASSET_FONT_ID
        | TY_ASSET_CURSOR_ID => 10,
        _ => return Err(LoadError::TokenAbiMismatch),
    })
}

pub(super) fn slot_diff_mask(ty: u16, is_text_style: bool) -> u8 {
    if is_text_style {
        return 7; // DIFF_PAINT | DIFF_METRICS | DIFF_LAYOUT
    }
    match ty {
        TY_SIZE_SPEC_ID | TY_TRACK_SIZE_ID => 4, // DIFF_LAYOUT
        TY_LENGTH_ID | TY_RATIO_SCALE_ID | TY_ASSET_FONT_ID => 6, // DIFF_LAYOUT | DIFF_METRICS
        TY_NUMBER_ID | TY_INT_ID | TY_RATIO_ID | TY_STRING_ID => 7,
        _ => 1, // DIFF_PAINT
    }
}

#[derive(Clone)]
pub(super) struct ImportedToken {
    pub path: String,
    pub ty: u16,
    pub slot_type_tag: u8,
    pub type_abi_hash: u64,
}

#[derive(Clone)]
pub(super) struct HostSlotMeta {
    pub ty: u16,
    pub tag: u8,
    pub type_abi_hash: u64,
}

#[derive(Clone)]
pub(super) struct HostSchemaMeta {
    pub name: String,
    pub slots: BTreeMap<String, HostSlotMeta>,
}

pub(super) fn asset_alias(path: &str, raw: &str) -> bool {
    let stripped = path.strip_prefix("assets/").unwrap_or(path);
    stripped == raw
        || stripped
            .rsplit_once('.')
            .is_some_and(|(stem, ext)| stem == raw && !ext.contains('/'))
}

fn color_uses_hdr(color: [u32; 4]) -> bool {
    color.iter().take(3).any(|&b| f32::from_bits(b) > 1.0)
}

impl Image {
    /// Phase 1: Register token schemas (owned vs host-imported for Mod), project nominal
    /// types and declarations, and pre-allocate schema/slot IDs without interning strings
    /// or freezing `EncodedTypes`.
    pub(super) fn prepare_tokens(
        &mut self,
        i: &Inputs,
        pkg: PackageId,
        schemas: &[OwnerId],
        themes: &[OwnerId],
        role: BundleRole,
        projection: (&mut HirResolver<'_>, &[OwnerId]),
    ) -> Result<()> {
        let root_spec = i.specs.get(&pkg).ok_or(INVALID)?;
        let mut enums = BTreeMap::new();
        let all_schemas: Vec<OwnerId> = projection
            .1
            .iter()
            .copied()
            .filter(|o| o.local.kind == ItemKind::Tokens)
            .collect();
        for &o in &all_schemas {
            let table = i.tables.get(&o.file).ok_or(INVALID)?;
            let Some(schema) = table.tokens.get(&o) else {
                continue;
            };
            let owned = role == BundleRole::App || root_spec.files.contains_key(&o.file);
            if !owned && role != BundleRole::Mod {
                continue;
            }
            for field in schema.slots.values() {
                if table.types.opaque_style(field.ty) {
                    if owned {
                        self.text_style_ty = Some(self.types.text_style().map_err(|_| CAP)?);
                    }
                } else if table.types.is_unit_enum(field.ty) {
                    let id = projection
                        .0
                        .types
                        .import(&table.types, field.ty, &BTreeMap::new());
                    let ty = self.project(i, &projection.0.types, id, 0)?;
                    enums.insert((o.file, field.ty), ty);
                }
            }
        }
        self.external_types(i, projection.0, projection.1, role)?;
        self.declarations(i, projection.0, projection.1)?;

        // Register owned schemas and Mod host-schema metadata.
        // Number App schemas sequentially across all loaded schemas before pruning
        // unreferenced non-exported schemas, whereas Mod numbers only root-owned schemas from 3.
        let mut next_mod_schema = 0usize;
        for (pos, &owner) in all_schemas.iter().enumerate() {
            let table = i.tables.get(&owner.file).ok_or(INVALID)?;
            let schema = i
                .tables
                .get(&owner.file)
                .and_then(|t| t.tokens.get(&owner))
                .ok_or(INVALID)?;
            let is_owned = schemas.contains(&owner)
                && (role == BundleRole::App || root_spec.files.contains_key(&owner.file));
            if is_owned {
                let id = if role == BundleRole::App {
                    short(pos + 2)?
                } else {
                    let id = short(next_mod_schema + 3)?;
                    next_mod_schema += 1;
                    id
                };
                if id > 255 {
                    return Err(CAP);
                }
                self.schema_ids.insert(owner, id);
                let mut next = 0usize;
                for (key, field) in &schema.slots {
                    let index = short(next)?;
                    if table.types.opaque_style(field.ty) {
                        let ty = self.text_style_ty.ok_or(INVALID)?;
                        self.token_ids.insert((owner, key.clone()), (id, index, ty));
                        next += 4;
                    } else if let Some(&ty) = enums.get(&(owner.file, field.ty)) {
                        self.token_ids.insert((owner, key.clone()), (id, index, ty));
                        next += 1;
                    } else {
                        let ty = table.types.as_primitive(field.ty).ok_or(INVALID)?.abi();
                        self.token_ids.insert((owner, key.clone()), (id, index, ty));
                        next += 1;
                    }
                }
            } else if role == BundleRole::Mod {
                let mut slots = BTreeMap::new();
                for (key, field) in &schema.slots {
                    if table.types.opaque_style(field.ty) {
                        let ty = self.types.text_style().map_err(|_| CAP)?;
                        slots.insert(
                            key.clone(),
                            HostSlotMeta {
                                ty,
                                tag: TEXT_STYLE_TAG,
                                type_abi_hash: 0,
                            },
                        );
                    } else if let Some(&ty) = enums.get(&(owner.file, field.ty)) {
                        let def = self.types.get(ty).ok_or(INVALID)?;
                        let hash = discrete_enum_abi_hash(
                            &def.name,
                            def.members.iter().map(|(k, _)| k.as_str()),
                        )
                        .ok_or(INVALID)?;
                        slots.insert(
                            key.clone(),
                            HostSlotMeta {
                                ty,
                                tag: SLOT_TYPE_TAG_DISCRETE_ENUM,
                                type_abi_hash: hash,
                            },
                        );
                    } else if let Some(ty) = table.types.as_primitive(field.ty).map(|p| p.abi())
                        && let Ok(tag) = slot_kind(ty)
                    {
                        slots.insert(
                            key.clone(),
                            HostSlotMeta {
                                ty,
                                tag,
                                type_abi_hash: 0,
                            },
                        );
                    }
                }
                self.host_schemas.insert(
                    owner,
                    HostSchemaMeta {
                        name: schema.name.clone(),
                        slots,
                    },
                );
            }
        }

        // Pre-register Mod theme overrides targeting host schemas into schema 2.
        if role == BundleRole::Mod {
            for &owner in themes {
                let t = i
                    .tables
                    .get(&owner.file)
                    .and_then(|t| t.themes.get(&owner))
                    .ok_or(INVALID)?;
                let schema = t.schema_owner.ok_or(INVALID)?;
                if !self.schema_ids.contains_key(&schema) {
                    for key in &t.affected {
                        if self.skip_implicit_host_text_style(schema, t, key) {
                            continue;
                        }
                        let _ = self.import_host_token(schema, key)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Host `TextStyle` slots cannot be imported into Mod bundles; skip ones only transitively
    /// derived from an overridden scalar slot while keeping explicit overrides failing with `E612`.
    fn skip_implicit_host_text_style(
        &self,
        schema: OwnerId,
        theme: &ThemeSummary,
        key: &str,
    ) -> bool {
        !theme.explicit_overrides.contains(key)
            && self
                .host_schemas
                .get(&schema)
                .and_then(|meta| meta.slots.get(key))
                .is_some_and(|slot| slot.tag == TEXT_STYLE_TAG)
    }

    /// Lazily allocate an imported host token slot in `IMPORTED_SCHEMA_ID (2)` for Mod bundles.
    pub(super) fn import_host_token(
        &mut self,
        schema: OwnerId,
        key: &str,
    ) -> Result<(u16, u16, u16)> {
        let map_key = (schema, key.to_owned());
        if let Some(&idx) = self.imported_token_ids.get(&map_key) {
            let entry = self.imported_tokens.get(usize::from(idx)).ok_or(INVALID)?;
            return Ok((IMPORTED_SCHEMA_ID, idx, entry.ty));
        }
        let meta = self
            .host_schemas
            .get(&schema)
            .ok_or(LoadError::TokenAbiMismatch)?;
        let slot = meta.slots.get(key).ok_or(LoadError::TokenAbiMismatch)?;
        if slot.tag == TEXT_STYLE_TAG {
            return Err(LoadError::TokenAbiMismatch);
        }
        let idx = short(self.imported_tokens.len())?;
        self.imported_tokens.push(ImportedToken {
            path: format!("{}{key}", meta.name),
            ty: slot.ty,
            slot_type_tag: slot.tag,
            type_abi_hash: slot.type_abi_hash,
        });
        self.imported_token_ids.insert(map_key, idx);
        Ok((IMPORTED_SCHEMA_ID, idx, slot.ty))
    }

    /// Compact Mod imported token slots to only those referenced by live DAGs or Mod themes.
    pub(super) fn project_imported_slots(&mut self, i: &Inputs, themes: &[OwnerId]) -> Result<()> {
        if self.imported_tokens.is_empty() {
            return Ok(());
        }
        let mut live = BTreeSet::new();
        for dag in &self.dags {
            for expr in dag.root.preorder() {
                if let E::Load {
                    opcode: OP_LOAD_TOKEN,
                    a: IMPORTED_SCHEMA_ID,
                    b,
                } = expr.kind
                {
                    live.insert(b);
                }
            }
        }
        for &owner in themes {
            let t = i
                .tables
                .get(&owner.file)
                .and_then(|t| t.themes.get(&owner))
                .ok_or(INVALID)?;
            let schema = t.schema_owner.ok_or(INVALID)?;
            if !self.schema_ids.contains_key(&schema) {
                for key in &t.affected {
                    if let Some(&slot) = self.imported_token_ids.get(&(schema, key.clone())) {
                        live.insert(slot);
                    }
                }
            }
        }
        let relocated: BTreeMap<u16, u16> = live.into_iter().zip(0u16..).collect();
        let mut idx = 0u16..;
        self.imported_tokens
            .retain(|_| idx.next().is_some_and(|id| relocated.contains_key(&id)));
        self.imported_token_ids.retain(|_, id| {
            if let Some(&new) = relocated.get(id) {
                *id = new;
                true
            } else {
                false
            }
        });
        for dag in &mut self.dags {
            dag.root.visit_mut(&mut |expr| {
                if let E::Load {
                    opcode: OP_LOAD_TOKEN,
                    a: IMPORTED_SCHEMA_ID,
                    b,
                } = expr.kind
                    && let Some(&new) = relocated.get(&b)
                    && new != b
                {
                    expr.kind = E::Load {
                        opcode: OP_LOAD_TOKEN,
                        a: IMPORTED_SCHEMA_ID,
                        b: new,
                    };
                }
            });
        }
        Ok(())
    }

    /// Collect all asset IDs referenced by owned token schemas and emitted themes so
    /// `prune_resources` retains them before encoding `AssetAndFontTable` and `RawTokenTables`.
    pub(super) fn collect_token_assets(
        &self,
        i: &Inputs,
        lut: &ThemeSkinLut,
        schemas: &[OwnerId],
        themes: &[OwnerId],
    ) -> Result<BTreeSet<u32>> {
        let mut retained = BTreeSet::new();
        for &owner in schemas {
            if !self.schema_ids.contains_key(&owner) {
                continue;
            }
            let pkg = i.scopes.get(&owner.file).ok_or(INVALID)?.package;
            let schema = i
                .tables
                .get(&owner.file)
                .and_then(|t| t.tokens.get(&owner))
                .ok_or(INVALID)?;
            let values = lut.tokens.get(&(None, owner)).ok_or(INVALID)?;
            for key in schema.slots.keys() {
                let &(_, _, ty) = self.token_ids.get(&(owner, key.clone())).ok_or(INVALID)?;
                if slot_kind(ty).ok() == Some(10)
                    && let Some(V::String(path)) = values.get(key)
                    && let Some(&asset) = self.resolve_asset_id(pkg, path)
                {
                    retained.insert(asset);
                }
            }
        }
        for &owner in themes {
            let t = i
                .tables
                .get(&owner.file)
                .and_then(|t| t.themes.get(&owner))
                .ok_or(INVALID)?;
            let schema = t.schema_owner.ok_or(INVALID)?;
            let theme_pkg = i.scopes.get(&owner.file).ok_or(INVALID)?.package;
            let schema_pkg = i.scopes.get(&schema.file).ok_or(INVALID)?.package;
            let theme_values = lut.tokens.get(&(Some(owner), schema)).ok_or(INVALID)?;
            let base_values = lut.tokens.get(&(None, schema));
            let imported = !self.schema_ids.contains_key(&schema);
            for (key, value) in theme_values {
                let affected = t.affected.contains(key);
                if imported {
                    if !affected || self.skip_implicit_host_text_style(schema, t, key) {
                        continue;
                    }
                } else if !affected && base_values.and_then(|m| m.get(key)) == Some(value) {
                    continue;
                }
                let ty = if imported {
                    self.imported_token_ids
                        .get(&(schema, key.clone()))
                        .and_then(|&idx| self.imported_tokens.get(usize::from(idx)))
                        .map(|entry| entry.ty)
                } else {
                    self.token_ids.get(&(schema, key.clone())).map(|v| v.2)
                };
                if let Some(ty) = ty
                    && slot_kind(ty).ok() == Some(10)
                    && let V::String(path) = value
                    && let Some(&asset) = self
                        .resolve_asset_id(theme_pkg, path)
                        .or_else(|| self.resolve_asset_id(schema_pkg, path))
                {
                    retained.insert(asset);
                }
            }
        }
        Ok(retained)
    }

    pub(super) fn register_pool_tokens(&mut self) -> Result<()> {
        self.pools.clear_tokens();
        for &(schema, slot, ty) in self.token_ids.values() {
            let tag = if Some(ty) == self.text_style_ty {
                TEXT_STYLE_TAG
            } else if ty >= FIRST_NOMINAL_TYPE_ID {
                SLOT_TYPE_TAG_DISCRETE_ENUM
            } else {
                slot_kind(ty)?
            };
            self.pools.token(schema, slot, ty, tag)?;
        }
        for (index, slot) in self.imported_tokens.iter().enumerate() {
            self.pools.token(
                IMPORTED_SCHEMA_ID,
                short(index)?,
                slot.ty,
                slot.slot_type_tag,
            )?;
        }
        Ok(())
    }

    /// Encode the type and schema table in wire order
    /// (interning discrete-enum `enum_symbols` first, then schema field paths).
    pub(super) fn encode_type_and_schema_table(
        &mut self,
        i: &Inputs,
        schemas: &[OwnerId],
        role: BundleRole,
    ) -> Result<Section> {
        let encoded = self.encoded.as_ref().ok_or(INVALID)?;
        let mut enum_symbols = BTreeMap::new();
        for slot in &self.imported_tokens {
            if slot.slot_type_tag == SLOT_TYPE_TAG_DISCRETE_ENUM {
                let ty = encoded.id(slot.ty).ok_or(INVALID)?;
                if let std::collections::btree_map::Entry::Vacant(entry) = enum_symbols.entry(ty) {
                    let nominal = self.types.get(slot.ty).ok_or(INVALID)?;
                    let mut symbol = nominal.name.clone();
                    for (name, _) in &nominal.members {
                        symbol.push('\0');
                        symbol.push_str(name);
                    }
                    entry.insert(self.strings.id(&symbol)?.checked_add(1).ok_or(CAP)?);
                }
            }
        }

        let mut owned_schemas: Vec<(u16, OwnerId)> = schemas
            .iter()
            .filter_map(|&o| Some((*self.schema_ids.get(&o)?, o)))
            .collect();
        owned_schemas.sort_unstable_by_key(|&(id, _)| id);

        let mut types_bytes = Vec::new();
        let nominal = count(encoded.headers.len())?;
        words(
            &mut types_bytes,
            [
                nominal,
                count(encoded.children.len())?,
                count(owned_schemas.len())?,
                count(self.imported_tokens.len())?,
            ],
        );
        let mut units = vec![0u8; encoded.children.len().div_ceil(8)];
        for (index, (h, set)) in encoded.headers.iter().zip(&encoded.units).enumerate() {
            let ty = FIRST_NOMINAL_TYPE_ID
                .checked_add(short(index)?)
                .ok_or(CAP)?;
            let [a, b, c, d] = enum_symbols
                .get(&ty)
                .copied()
                .unwrap_or_default()
                .to_le_bytes();
            types_bytes.extend([h.kind as u8, 0, a, b]);
            words(&mut types_bytes, [h.child_offset]);
            halves(&mut types_bytes, [h.child_count]);
            types_bytes.extend([c, d]);
            for &idx in set {
                let n = (h.child_offset as usize)
                    .checked_add(usize::from(idx))
                    .ok_or(INVALID)?;
                *units.get_mut(n / 8).ok_or(INVALID)? |= 1 << (n % 8);
            }
        }
        halves(&mut types_bytes, encoded.children.iter().copied());
        types_bytes.extend(units);

        for (id, owner) in owned_schemas {
            let pkg = i.scopes.get(&owner.file).ok_or(INVALID)?.package;
            let pkg_name = &i.specs.get(&pkg).ok_or(INVALID)?.name;
            let schema = i
                .tables
                .get(&owner.file)
                .and_then(|t| t.tokens.get(&owner))
                .ok_or(INVALID)?;
            types_bytes.extend(crate::blake3_128_domain(
                crate::DOMAIN_PKGID,
                pkg_name.as_bytes(),
                &[],
            ));
            types_bytes.extend(blake3_64(schema.name.as_bytes()).to_le_bytes());
            halves(
                &mut types_bytes,
                [id, u16::from(schema.visibility == Some(Visibility::Public))],
            );
            words(&mut types_bytes, [count(schema.slots.len())?]);
            for key in schema.slots.keys() {
                let &(_, index, ty) = self.token_ids.get(&(owner, key.clone())).ok_or(INVALID)?;
                let (tag, hash) = if Some(ty) == self.text_style_ty {
                    (TEXT_STYLE_TAG, 0u64)
                } else if ty >= FIRST_NOMINAL_TYPE_ID {
                    let def = self.types.get(ty).ok_or(INVALID)?;
                    let hash = discrete_enum_abi_hash(
                        &def.name,
                        def.members.iter().map(|(k, _)| k.as_str()),
                    )
                    .ok_or(INVALID)?;
                    (SLOT_TYPE_TAG_DISCRETE_ENUM, hash)
                } else {
                    (slot_kind(ty)?, 0u64)
                };
                if role == BundleRole::App && schema.visibility == Some(Visibility::Public) {
                    self.exported_tokens.insert(
                        format!("{}{key}", schema.name),
                        crate::ExportedTokenAbi {
                            slot_type_tag: tag,
                            type_abi_hash: hash,
                        },
                    );
                }
                words(&mut types_bytes, [self.strings.id(key)?]);
                halves(&mut types_bytes, [index, u16::from(tag)]);
                types_bytes.extend(hash.to_le_bytes());
            }
        }

        let encoded = self.encoded.as_ref().ok_or(INVALID)?;
        for (index, slot) in self.imported_tokens.iter().enumerate() {
            let record_start = types_bytes.len();
            let ty = encoded.id(slot.ty).ok_or(INVALID)?;
            types_bytes.extend(blake3_64(slot.path.as_bytes()).to_le_bytes());
            types_bytes.extend(slot.type_abi_hash.to_le_bytes());
            halves(&mut types_bytes, [short(index)?]);
            types_bytes.extend([slot.slot_type_tag, 0]);
            halves(&mut types_bytes, [ty, 0]);
            let desc =
                ImportedTokenSlotDesc::decode_24b(types_bytes.get(record_start..).ok_or(INVALID)?)?;
            verify_imported_token_slot(desc, slot.slot_type_tag, slot.type_abi_hash, |local| {
                let nominal = self.types.get(slot.ty)?;
                if local != ty || encoded.kind(local) != Some(NominalTypeKind::Enum) {
                    return None;
                }
                discrete_enum_abi_hash(
                    &nominal.name,
                    nominal.members.iter().map(|(name, _)| name.as_str()),
                )
            })?;
        }

        Ok(section(
            SectionKind::TypeAndSchemaTable,
            nominal,
            types_bytes,
        ))
    }

    /// Phase 4b: Encode `SectionKind::RawTokenTables` AFTER `AssetAndFontTable` using a unified
    /// slot writer for both schema defaults and theme overrides.
    pub(super) fn encode_raw_tokens(
        &mut self,
        i: &Inputs,
        lut: &ThemeSkinLut,
        schemas: &[OwnerId],
        themes: &[OwnerId],
        role: BundleRole,
        font_count: u32,
    ) -> Result<Section> {
        let profile = self.profile;
        let mut owned_schemas: Vec<(u16, OwnerId)> = schemas
            .iter()
            .filter_map(|&o| Some((*self.schema_ids.get(&o)?, o)))
            .collect();
        owned_schemas.sort_unstable_by_key(|&(id, _)| id);

        let mut raw = Vec::new();
        let mut slots = 0u32;
        words(
            &mut raw,
            [count(owned_schemas.len())?, count(themes.len())?, 0, 0],
        );

        for (id, owner) in owned_schemas {
            let pkg = i.scopes.get(&owner.file).ok_or(INVALID)?.package;
            let schema = i
                .tables
                .get(&owner.file)
                .and_then(|t| t.tokens.get(&owner))
                .ok_or(INVALID)?;
            halves(&mut raw, [id, 0]);
            words(&mut raw, [count(schema.slots.len())?]);
            let values = lut.tokens.get(&(None, owner)).ok_or(INVALID)?;
            for key in schema.slots.keys() {
                let &(_, index, ty) = self.token_ids.get(&(owner, key.clone())).ok_or(INVALID)?;
                let value = values.get(key).ok_or(INVALID)?;
                let added = self.write_token_slot(
                    &mut raw, pkg, None, role, &profile, font_count, index, ty, value,
                )?;
                slots = slots.checked_add(added).ok_or(CAP)?;
            }
        }

        for &owner in themes {
            let t = i
                .tables
                .get(&owner.file)
                .and_then(|t| t.themes.get(&owner))
                .ok_or(INVALID)?;
            let schema = t.schema_owner.ok_or(INVALID)?;
            let theme_pkg = i.scopes.get(&owner.file).ok_or(INVALID)?.package;
            let schema_pkg = i.scopes.get(&schema.file).ok_or(INVALID)?.package;
            let name = self.strings.id(&t.name)?;
            let imported = !self.schema_ids.contains_key(&schema);
            let schema_id = self
                .schema_ids
                .get(&schema)
                .copied()
                .unwrap_or(IMPORTED_SCHEMA_ID);
            let theme_values = lut.tokens.get(&(Some(owner), schema)).ok_or(INVALID)?;
            let base_values = lut.tokens.get(&(None, schema));
            let mut data = Vec::new();
            let mut mask = 0u8;
            let mut entry_count = 0u32;
            let mut theme_slots = 0u32;
            for (key, value) in theme_values {
                let affected = t.affected.contains(key);
                if imported {
                    if !affected || self.skip_implicit_host_text_style(schema, t, key) {
                        continue;
                    }
                } else if !affected && base_values.and_then(|m| m.get(key)) == Some(value) {
                    continue;
                }
                let (idx, ty) = if imported {
                    let &idx = self
                        .imported_token_ids
                        .get(&(schema, key.clone()))
                        .ok_or(LoadError::TokenAbiMismatch)?;
                    let ty = self
                        .imported_tokens
                        .get(usize::from(idx))
                        .ok_or(INVALID)?
                        .ty;
                    (idx, ty)
                } else {
                    let &(_, idx, ty) =
                        self.token_ids.get(&(schema, key.clone())).ok_or(INVALID)?;
                    (idx, ty)
                };
                mask |= slot_diff_mask(ty, Some(ty) == self.text_style_ty);
                let added = self.write_token_slot(
                    &mut data,
                    schema_pkg,
                    Some(theme_pkg),
                    role,
                    &profile,
                    font_count,
                    idx,
                    ty,
                    value,
                )?;
                theme_slots = theme_slots.checked_add(added).ok_or(CAP)?;
                entry_count = entry_count.checked_add(1).ok_or(CAP)?;
            }
            words(&mut raw, [name]);
            halves(&mut raw, [schema_id]);
            raw.extend([
                mask,
                u8::from(t.visibility == Some(Visibility::Public))
                    | (u8::from(t.is_high_contrast) << 1),
            ]);
            words(&mut raw, [entry_count]);
            raw.extend(data);
            slots = slots.checked_add(theme_slots).ok_or(CAP)?;
        }

        Ok(section(SectionKind::RawTokenTables, slots, raw))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn write_token_slot(
        &mut self,
        bytes: &mut Vec<u8>,
        schema_pkg: PackageId,
        theme_pkg: Option<PackageId>,
        role: BundleRole,
        profile: &MountProfile,
        font_count: u32,
        index: u16,
        ty: u16,
        value: &V,
    ) -> Result<u32> {
        if Some(ty) == self.text_style_ty {
            let primary_pkg = theme_pkg.unwrap_or(schema_pkg);
            self.text_style(
                bytes,
                index,
                primary_pkg,
                schema_pkg,
                role,
                font_count,
                value,
            )?;
            return Ok(4);
        }
        if ty >= FIRST_NOMINAL_TYPE_ID {
            self.enum_slot(bytes, index, ty, value)?;
            return Ok(1);
        }
        let kind = slot_kind(ty)?;
        if kind == 10 {
            let V::String(path) = value else {
                return Err(LoadError::TokenAbiMismatch);
            };
            let asset = theme_pkg
                .and_then(|pkg| self.resolve_asset_id(pkg, path))
                .or_else(|| self.resolve_asset_id(schema_pkg, path))
                .copied()
                .ok_or(INVALID)?;
            halves(bytes, [index, 10]);
            words(bytes, [asset, 0, 0, 0]);
            return Ok(1);
        }
        halves(bytes, [index, u16::from(kind)]);
        let raw = match expression::constant(value.clone(), Some(ty))?.into_kind() {
            E::Constant(Constant::Color(color)) => {
                verify_static_rgba_slot(
                    color.map(f32::from_bits),
                    role,
                    profile.allow_mod_hdr_headroom,
                )?;
                if color_uses_hdr(color) {
                    self.token_uses_hdr = true;
                }
                words(bytes, color);
                return Ok(1);
            }
            E::Constant(Constant::String(s)) => u64::from(self.strings.id(&s)?),
            E::Constant(Constant::Bits(bits)) => bits,
            _ => return Err(LoadError::TokenAbiMismatch),
        };
        bytes.extend(raw.to_le_bytes());
        bytes.extend([0; 8]);
        Ok(1)
    }

    pub(super) fn resolve_asset_id_for_kind(
        &self,
        pkg: PackageId,
        raw: &str,
        kind: u8,
    ) -> Option<&u32> {
        let normalized = crate::manifest::normalize_lexical_relative_path("", raw)?;
        if let Some(id) = self.asset_entries.get(&(pkg, raw.to_owned(), kind)) {
            return Some(id);
        }
        if let Some(id) = self.asset_entries.get(&(pkg, normalized.clone(), kind)) {
            return Some(id);
        }
        if let Some(id) = self.asset_entries.iter().find_map(|((p, path, k), id)| {
            (*p == pkg && *k == kind && asset_alias(path, &normalized)).then_some(id)
        }) {
            return Some(id);
        }
        self.resolve_asset_id(pkg, raw)
    }

    pub(super) fn resolve_asset_id(&self, pkg: PackageId, raw: &str) -> Option<&u32> {
        let normalized = crate::manifest::normalize_lexical_relative_path("", raw)?;
        if let Some(id) = self.assets.get(&(pkg, raw.to_owned())) {
            return Some(id);
        }
        let raw = normalized.as_str();
        if let Some(id) = self.assets.get(&(pkg, raw.to_owned())) {
            return Some(id);
        }
        self.assets.iter().find_map(|((p, path), id)| {
            if *p != pkg {
                return None;
            }
            if asset_alias(path, raw) {
                Some(id)
            } else {
                None
            }
        })
    }

    fn enum_slot(&self, data: &mut Vec<u8>, idx: u16, ty: u16, value: &V) -> Result<()> {
        let V::Enum { name, .. } = value else {
            return Err(INVALID);
        };
        let def = self.types.get(ty).ok_or(INVALID)?;
        let ordinal = def
            .members
            .iter()
            .position(|(n, _)| n == name)
            .ok_or(INVALID)?;
        halves(data, [idx, u16::from(SLOT_TYPE_TAG_DISCRETE_ENUM)]);
        words(data, [count(ordinal)?, 0, 0, 0]);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn text_style(
        &self,
        data: &mut Vec<u8>,
        index: u16,
        pkg: PackageId,
        fallback_pkg: PackageId,
        role: BundleRole,
        font_count: u32,
        value: &V,
    ) -> Result<()> {
        use emit::pools::Metric;
        let V::Record(fields) = value else {
            return Err(INVALID);
        };
        let mut slots = [[0u32; 4]; 4];
        let keyword = |metric: Metric, val: &V| -> Result<u32> {
            let variants = metric.variants();
            let pos = match val {
                V::Enum { name, .. } => variants.iter().position(|&v| v == name),
                V::U64(h) => variants.iter().position(|&v| blake3_64(v.as_bytes()) == *h),
                _ => None,
            }
            .ok_or(INVALID)?;
            count(pos)
        };
        for (key, val) in fields.iter() {
            match (key.as_str(), val) {
                ("font_family", V::String(family)) => {
                    slots[0][0] |= 1 << 0;
                    slots[0][1] = *self
                        .fonts
                        .get(&(pkg, family.clone()))
                        .or_else(|| self.fonts.get(&(fallback_pkg, family.clone())))
                        .ok_or(INVALID)?;
                }
                (
                    "font_size",
                    V::Length {
                        unit_tag,
                        value_bits,
                    },
                ) => {
                    slots[0][0] |= 1 << 1;
                    slots[1][0] = *unit_tag;
                    slots[1][1] = *value_bits;
                }
                ("font_weight", V::Int(w)) => {
                    slots[0][0] |= 1 << 2;
                    let w = u32::from(
                        u16::try_from(*w).map_err(|_| LoadError::ModPolicyOrBoundsViolation)?,
                    );
                    slots[0][2] = (slots[0][2] & 0xffff_0000) | w;
                }
                (
                    "line_height",
                    V::Length {
                        unit_tag,
                        value_bits,
                    },
                ) => {
                    slots[0][0] |= 1 << 3;
                    slots[1][2] = *value_bits;
                    slots[1][3] = *unit_tag;
                }
                ("line_height", V::FloatBits(v)) => {
                    slots[0][0] |= 1 << 3;
                    slots[1][2] = (f64::from_bits(*v) as f32).to_bits();
                }
                ("font_style", val) => {
                    slots[0][0] |= 1 << 4;
                    slots[0][3] |= keyword(Metric::FontStyle, val)?;
                }
                ("font_numeric", val) => {
                    slots[0][0] |= 1 << 5;
                    slots[0][3] |= keyword(Metric::FontNumeric, val)? << 8;
                }
                (
                    "letter_spacing",
                    V::Length {
                        unit_tag,
                        value_bits,
                    },
                ) => {
                    slots[0][0] |= 1 << 6;
                    slots[2][0] = *unit_tag;
                    slots[2][1] = *value_bits;
                }
                ("lang", V::Null) => {
                    slots[0][0] |= 1 << 7;
                }
                ("lang", V::String(locale)) => {
                    slots[0][0] |= 1 << 7;
                    let id = self
                        .locales
                        .iter()
                        .position(|l| l == locale)
                        .ok_or(INVALID)?;
                    let id = u32::from(u16::try_from(id).map_err(|_| CAP)?);
                    slots[0][2] = (slots[0][2] & 0x0000_ffff) | (id << 16);
                }
                ("overflow_wrap", val) => {
                    slots[0][0] |= 1 << 8;
                    slots[0][3] |= keyword(Metric::OverflowWrap, val)? << 16;
                }
                _ => return Err(INVALID),
            }
        }
        self.verify_text_style_slots(role, font_count, slots)?;
        halves(data, [index, u16::from(TEXT_STYLE_TAG)]);
        for lane in slots {
            words(data, lane);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_style_prefers_theme_font_and_falls_back_to_schema() -> Result<()> {
        let schema = PackageId::new(1);
        let theme = PackageId::new(2);
        let mut image = Image {
            text_style_ty: Some(FIRST_NOMINAL_TYPE_ID),
            ..Image::default()
        };
        image.fonts.insert((schema, "Body".into()), 0);
        image.fonts.insert((theme, "Body".into()), 1);
        let value = V::Record(BTreeMap::from([(
            "font_family".into(),
            V::String("Body".into()),
        )]));
        for expected in [1, 0] {
            let mut bytes = Vec::new();
            image.write_token_slot(
                &mut bytes,
                schema,
                Some(theme),
                BundleRole::App,
                &MountProfile::default(),
                2,
                0,
                FIRST_NOMINAL_TYPE_ID,
                &value,
            )?;
            assert_eq!(SafeBytes::new(&bytes).u32_le(8), Some(expected));
            image.fonts.remove(&(theme, "Body".into()));
        }
        Ok(())
    }

    #[test]
    fn resolve_asset_id_allows_in_root_parent_normalization_and_rejects_escapes() {
        let pkg = PackageId::new(1);
        let mut image = Image::default();
        image
            .assets
            .insert((pkg, "assets/remote.atlas.json/tile".into()), 7);
        assert_eq!(
            image.resolve_asset_id(pkg, "assets/scenes/../remote.atlas.json/tile"),
            Some(&7)
        );
        assert_eq!(
            image.resolve_asset_id(pkg, "./remote.atlas.json/tile"),
            Some(&7)
        );
        assert_eq!(
            image.resolve_asset_id(pkg, "../remote.atlas.json/tile"),
            None
        );
        assert_eq!(
            image.resolve_asset_id(pkg, "assets/../../remote.atlas.json/tile"),
            None
        );
        assert_eq!(
            image.resolve_asset_id(pkg, "/assets/remote.atlas.json/tile"),
            None
        );
    }
}
