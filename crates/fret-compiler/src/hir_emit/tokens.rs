use super::*;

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
        TY_ASSET_ICON_ID | TY_ASSET_IMAGE_ID | TY_ASSET_CUE_ID | TY_ASSET_FONT_ID => 10,
        _ => return Err(LoadError::TokenAbiMismatch),
    })
}
fn slot(bytes: &mut Vec<u8>, strings: &mut Strings, id: u16, ty: u16, value: &V) -> Result<()> {
    halves(bytes, [id, u16::from(slot_kind(ty)?)]);
    let raw = match expression::constant(value.clone(), Some(ty))?.kind {
        E::Constant(Constant::Color(color)) => {
            words(bytes, color);
            return Ok(());
        }
        E::Constant(Constant::String(s)) => u64::from(strings.id(&s)?),
        E::Constant(Constant::Bits(bits)) => bits,
        _ => return Err(LoadError::TokenAbiMismatch),
    };
    bytes.extend(raw.to_le_bytes());
    bytes.extend([0; 8]);
    Ok(())
}
impl Image {
    pub(super) fn tokens(
        &mut self,
        i: &Inputs,
        lut: &ThemeSkinLut,
        schemas: &[OwnerId],
        themes: &[OwnerId],
        role: BundleRole,
        projection: (&mut HirResolver<'_>, &[OwnerId]),
    ) -> Result<(Section, Section)> {
        let mut types = Vec::new();
        let mut raw = Vec::new();
        let mut slots = 0u32;
        let mut style = None;
        let mut enums = BTreeMap::new();
        for &o in schemas {
            let scope = &i.scopes[&o.file];
            for field in i.tables[&o.file].tokens[&o].slots.values() {
                if field.ty_label == "TextStyle" {
                    style = Some(self.types.text_style().map_err(|_| CAP)?);
                } else if let Some(sym) = scope.resolve(&field.ty_label)
                    && sym.kind == ItemKind::Enum
                {
                    let def = &i.tables[&sym.owner.file].enums[&sym.owner];
                    if def.variants.iter().any(|(_, p)| p.is_some()) {
                        return Err(INVALID);
                    }
                    let id = projection
                        .0
                        .resolve_nominal_decl(&sym, &[])
                        .map_err(|_| INVALID)?;
                    let ty = self.project(i, &projection.0.types, id, 0)?;
                    enums.insert((o.file, field.ty_label.clone()), ty);
                }
            }
        }
        if role == BundleRole::App {
            self.external_types(i, projection.0, projection.1)?;
        }
        self.declarations(i, projection.0, projection.1)?;
        let encoded = self.types.encode(role)?;
        let nominal = count(encoded.headers.len())?;
        words(
            &mut types,
            [
                nominal,
                count(encoded.children.len())?,
                count(schemas.len())?,
                0,
            ],
        );
        for h in &encoded.headers {
            types.extend([h.kind as u8, h.declared_taint, 0, 0]);
            words(&mut types, [h.child_offset]);
            halves(&mut types, [h.child_count, 0]);
        }
        halves(&mut types, encoded.children.iter().copied());
        let mut units = vec![0; encoded.children.len().div_ceil(8)];
        for (h, set) in encoded.headers.iter().zip(&encoded.units) {
            for &idx in set {
                let n = h.child_offset as usize + usize::from(idx);
                units[n / 8] |= 1 << (n % 8);
            }
        }
        types.extend(units);
        words(
            &mut raw,
            [count(schemas.len())?, count(themes.len())?, 0, 0],
        );
        let mut ids = BTreeMap::new();
        let mut schema_ids = projection
            .1
            .iter()
            .filter(|o| o.local.kind == ItemKind::Tokens)
            .enumerate();
        for &owner in schemas {
            let (n, _) = schema_ids.find(|(_, o)| **o == owner).ok_or(INVALID)?;
            let id = short(n + 2 + usize::from(role == BundleRole::Mod))?;
            if id > 255 {
                return Err(CAP);
            }
            ids.insert(owner, id);
            let lib = &i.libraries[&i.scopes[&owner.file].package];
            let schema = &lib.tokens[&owner];
            types.extend(crate::blake3_128_domain(
                crate::DOMAIN_PKGID,
                lib.package_name.as_bytes(),
                &[],
            ));
            types.extend(blake3_64(schema.name.as_bytes()).to_le_bytes());
            halves(
                &mut types,
                [id, u16::from(schema.visibility == Some(Visibility::Public))],
            );
            words(&mut types, [count(schema.slots.len())?]);
            halves(&mut raw, [id, 0]);
            words(&mut raw, [count(schema.slots.len())?]);
            let values = &lut.tokens[&(None, owner)];
            let mut next = 0usize;
            for (key, field) in &schema.slots {
                let index = short(next)?;
                if field.ty_label == "TextStyle" {
                    let ty = style.ok_or(INVALID)?;
                    self.token_ids.insert((owner, key.clone()), (id, index, ty));
                    words(&mut types, [self.strings.id(key)?]);
                    halves(&mut types, [index, 12]);
                    types.extend([0; 8]);
                    self.text_style(
                        &mut raw,
                        index,
                        lib.package_id,
                        values.get(key).ok_or(INVALID)?,
                    )?;
                    next += 4;
                    slots = slots.checked_add(4).ok_or(CAP)?;
                    continue;
                }
                if let Some(&ty) = enums.get(&(owner.file, field.ty_label.clone())) {
                    self.token_ids.insert((owner, key.clone()), (id, index, ty));
                    let def = self.types.get(ty).ok_or(INVALID)?;
                    let hash = discrete_enum_abi_hash(
                        &def.name,
                        def.members.iter().map(|(k, _)| k.as_str()),
                    )
                    .ok_or(INVALID)?;
                    words(&mut types, [self.strings.id(key)?]);
                    halves(&mut types, [index, u16::from(SLOT_TYPE_TAG_DISCRETE_ENUM)]);
                    types.extend(hash.to_le_bytes());
                    self.enum_slot(&mut raw, index, ty, values.get(key).ok_or(INVALID)?)?;
                    next += 1;
                    slots = slots.checked_add(1).ok_or(CAP)?;
                    continue;
                }
                next += 1;
                let ty = expression::ty(&field.ty_label)?;
                self.token_ids.insert((owner, key.clone()), (id, index, ty));
                words(&mut types, [self.strings.id(key)?]);
                halves(&mut types, [index, u16::from(slot_kind(ty)?)]);
                types.extend([0; 8]);
                let value = values.get(key).ok_or(INVALID)?;
                if let V::String(path) = value
                    && slot_kind(ty)? == 10
                {
                    let asset = *self
                        .assets
                        .get(&(lib.package_id, path.clone()))
                        .ok_or(INVALID)?;
                    halves(&mut raw, [index, 10]);
                    words(&mut raw, [asset, 0, 0, 0]);
                } else {
                    slot(&mut raw, &mut self.strings, index, ty, value)?;
                }
                slots = slots.checked_add(1).ok_or(CAP)?;
            }
        }
        for &owner in themes {
            let t = &i.tables[&owner.file].themes[&owner];
            let schema = t.schema_owner.ok_or(INVALID)?;
            let name = self.strings.id(&t.name)?;
            let mut data = Vec::new();
            let mut mask = 0;
            let mut n = 0;
            for (key, value) in &lut.tokens[&(Some(owner), schema)] {
                if !t.affected.contains(key) && lut.tokens[&(None, schema)].get(key) == Some(value)
                {
                    continue;
                }
                let &(_, idx, ty) = self.token_ids.get(&(schema, key.clone())).ok_or(INVALID)?;
                if Some(ty) == style {
                    self.text_style(&mut data, idx, i.scopes[&schema.file].package, value)?;
                    n += 1;
                    slots = slots.checked_add(3).ok_or(CAP)?;
                    mask |= 7;
                    continue;
                }
                if ty >= FIRST_NOMINAL_TYPE_ID {
                    self.enum_slot(&mut data, idx, ty, value)?;
                    mask |= 1;
                    n += 1;
                    continue;
                }
                mask |= match ty {
                    TY_LENGTH_ID | TY_RATIO_SCALE_ID => 6,
                    TY_NUMBER_ID | TY_INT_ID | TY_RATIO_ID | TY_STRING_ID => 7,
                    _ => 1,
                };
                slot(&mut data, &mut self.strings, idx, ty, value)?;
                n += 1;
            }
            words(&mut raw, [name]);
            halves(&mut raw, [*ids.get(&schema).ok_or(INVALID)?]);
            raw.extend([
                mask,
                u8::from(t.visibility == Some(Visibility::Public))
                    | (u8::from(t.is_high_contrast) << 1),
            ]);
            words(&mut raw, [n]);
            raw.extend(data);
            slots = slots.checked_add(n).ok_or(CAP)?;
        }
        self.encoded = Some(encoded);
        Ok((
            section(SectionKind::TypeAndSchemaTable, nominal, types),
            section(SectionKind::RawTokenTables, slots, raw),
        ))
    }
}
impl Image {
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
    fn text_style(&self, data: &mut Vec<u8>, index: u16, pkg: PackageId, value: &V) -> Result<()> {
        let V::Record(fields) = value else {
            return Err(INVALID);
        };
        let mut lanes = [0u32; 16];
        for (key, val) in fields {
            match (key.as_str(), val) {
                ("font_family", V::String(family)) => {
                    lanes[0] |= 1;
                    lanes[1] = *self.fonts.get(&(pkg, family.clone())).ok_or(INVALID)?;
                }
                (
                    "font_size",
                    V::Length {
                        unit_tag,
                        value_bits,
                    },
                ) => {
                    lanes[0] |= 2;
                    lanes[4] = *unit_tag;
                    lanes[5] = *value_bits;
                }
                ("font_weight", V::Int(w)) => {
                    lanes[0] |= 4;
                    lanes[2] = u16::try_from(*w).map_err(|_| INVALID)?.into();
                }
                ("line_height", V::FloatBits(v)) => {
                    lanes[0] |= 8;
                    lanes[6] = (f64::from_bits(*v) as f32).to_bits();
                }
                (
                    "letter_spacing",
                    V::Length {
                        unit_tag,
                        value_bits,
                    },
                ) => {
                    lanes[0] |= 64;
                    lanes[8] = *unit_tag;
                    lanes[9] = *value_bits;
                }
                _ => return Err(INVALID),
            }
        }
        halves(data, [index, 12]);
        words(data, lanes);
        Ok(())
    }
}
