//! Cross-section verification of absolute line boxes.
use crate::*;
const INVALID: LoadError = LoadError::InvalidHeaderOrDigest;
const BOUNDS: LoadError = LoadError::ModPolicyOrBoundsViolation;

/// Final line-box admission after density and root-font scaling.
pub fn valid_line_height_pixels(role: BundleRole, px: f32) -> bool {
    px.is_finite() && px > 0. && (role != BundleRole::Mod || (8.0..=192.).contains(&px))
}

/// Compute a line box at the canonical admission scale (1 dp, 16 px per rem).
pub fn mod_line_height_pixels(terms: impl IntoIterator<Item = (u32, f32)>) -> Option<f32> {
    let mut px = 0f64;
    for (tag, value) in terms {
        px += f64::from(value)
            * match tag {
                LEN_TAG_DP | LEN_TAG_PX => 1.,
                LEN_TAG_REM => 16.,
                _ => return None,
            };
    }
    let px = px as f32;
    valid_line_height_pixels(BundleRole::Mod, px).then_some(px)
}

/// Derives the typography capability from ordered sections without trusting the header.
#[derive(Debug, Default)]
pub struct TypographyFeatures<'a> {
    symbols: &'a [u8],
    calcs: Vec<bool>,
    // Each address must satisfy the policy in the base table and every theme.
    lengths: std::collections::BTreeMap<u32, bool>,
}
fn take<'a>(src: &mut &'a [u8], n: usize) -> Result<SafeBytes<'a>, LoadError> {
    let (head, rest) = src.split_at_checked(n).ok_or(INVALID)?;
    *src = rest;
    Ok(SafeBytes::new(head))
}
impl<'a> TypographyFeatures<'a> {
    /// Inspect one section in directory order, returning its required feature bits.
    pub fn observe(
        &mut self,
        kind: SectionKind,
        mut src: &'a [u8],
        role: BundleRole,
    ) -> Result<u64, LoadError> {
        let mut required = false;
        match kind {
            SectionKind::StringAndSymPool => self.symbols = src,
            SectionKind::TypeAndSchemaTable if role == BundleRole::Mod && !src.is_empty() => {
                let header = take(&mut src, 16)?;
                let members = header.u32_le(4).ok_or(INVALID)? as usize;
                take(
                    &mut src,
                    (header.u32_le(0).ok_or(INVALID)? as usize)
                        .checked_mul(12)
                        .ok_or(INVALID)?,
                )?;
                take(&mut src, members.checked_mul(2).ok_or(INVALID)?)?;
                take(&mut src, members.div_ceil(8))?;
                for _ in 0..header.u32_le(8).ok_or(INVALID)? {
                    let schema = take(&mut src, 32)?;
                    take(
                        &mut src,
                        (schema.u32_le(28).ok_or(INVALID)? as usize)
                            .checked_mul(16)
                            .ok_or(INVALID)?,
                    )?;
                }
                for _ in 0..header.u32_le(12).ok_or(INVALID)? {
                    let slot = ImportedTokenSlotDesc::decode_24b(
                        take(&mut src, IMPORTED_TOKEN_SLOT_DESC_LEN)?.0,
                    )?;
                    if slot.expected_type_tag == 1 {
                        self.lengths
                            .insert(2 << 16 | u32::from(slot.local_slot), true);
                    }
                }
            }
            SectionKind::SizingAndCalcPool if role == BundleRole::Mod && !src.is_empty() => {
                let header = take(&mut src, 16)?;
                take(
                    &mut src,
                    (header.u32_le(0).ok_or(INVALID)? as usize)
                        .checked_mul(24)
                        .ok_or(INVALID)?,
                )?;
                for _ in 0..header.u32_le(4).ok_or(INVALID)? {
                    let n = take(&mut src, 4)?.u8_at(0).ok_or(INVALID)?;
                    let terms = take(&mut src, usize::from(n) * 8)?;
                    self.calcs.push(
                        mod_line_height_pixels(terms.0.as_chunks::<8>().0.iter().map(|t| {
                            let t = SafeBytes::new(t);
                            (
                                t.u32_le(0).unwrap_or_default(),
                                t.f32_le(4).unwrap_or(f32::NAN),
                            )
                        }))
                        .is_some(),
                    );
                }
            }
            SectionKind::RawTokenTables if !src.is_empty() => {
                let header = take(&mut src, 16)?;
                let schemas = header.u32_le(0).ok_or(INVALID)?;
                let themes = header.u32_le(4).ok_or(INVALID)?;
                for i in 0..schemas.checked_add(themes).ok_or(INVALID)? {
                    if i >= schemas {
                        take(&mut src, 4)?;
                    }
                    let table = take(&mut src, 8)?;
                    let schema = u32::from(table.u16_le(0).ok_or(INVALID)?);
                    for _ in 0..table.u32_le(4).ok_or(INVALID)? {
                        let slot = take(&mut src, 4)?;
                        let tag = slot.u16_le(2).ok_or(INVALID)?;
                        let data = take(&mut src, if tag == 12 { 64 } else { 16 })?;
                        if tag == 12 {
                            required |= self.absolute(
                                role,
                                data.u32_le(28).ok_or(INVALID)?,
                                data.u32_le(24).ok_or(INVALID)?,
                            )?;
                        }
                        if tag == 1 {
                            let key = schema << 16 | u32::from(slot.u16_le(0).ok_or(INVALID)?);
                            let valid = role != BundleRole::Mod
                                || self.mod_length(
                                    data.u32_le(4).ok_or(INVALID)?,
                                    data.u32_le(0).ok_or(INVALID)?,
                                );
                            *self.lengths.entry(key).or_insert(true) &= valid;
                        }
                    }
                }
            }
            SectionKind::TextMetricsPool if !src.is_empty() => {
                take(&mut src, TEXT_METRICS_HEADER_LEN)?;
                for row in src.as_chunks::<TEXT_METRIC_RECORD_LEN>().0 {
                    let row = SafeBytes::new(row);
                    let pos = 3 * TEXT_METRIC_COLUMN_LEN;
                    let bits = row.u32_le(pos + 4).ok_or(INVALID)?;
                    match row.u8_at(pos).ok_or(INVALID)? {
                        METRIC_LITERAL => {
                            required |= self.absolute(
                                role,
                                u32::from(row.u8_at(pos + 1).ok_or(INVALID)?),
                                bits,
                            )?
                        }
                        METRIC_TOKEN => {
                            if let Some(&valid) = self.lengths.get(&bits) {
                                if !valid {
                                    return Err(BOUNDS);
                                }
                                required = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            SectionKind::TemplateRom | SectionKind::SkinAndKeyframe | SectionKind::ModOverrides
                if !src.is_empty() =>
            {
                let header = take(&mut src, 16)?;
                for _ in 0..header.u32_le(0).ok_or(INVALID)? {
                    let count = if kind == SectionKind::ModOverrides {
                        let part = take(&mut src, 32)?;
                        let stride =
                            if header.u32_le(4) == Some(MOD_OVERRIDES_FLAG_WIDE_PSEUDO_MASK) {
                                MOD_OVERRIDE_GUARD_WIDE_LEN
                            } else {
                                8
                            };
                        for (offset, width) in [(20, stride), (28, ROM_MOTION_TRACK_LEN)] {
                            take(
                                &mut src,
                                (part.u32_le(offset).ok_or(INVALID)? as usize)
                                    .checked_mul(width)
                                    .ok_or(INVALID)?,
                            )?;
                        }
                        part.u32_le(24).ok_or(INVALID)? as usize
                    } else {
                        let owner = match (kind, role) {
                            (SectionKind::TemplateRom, _) => DagOwnerKind::AppComponent,
                            (_, BundleRole::Mod) => DagOwnerKind::ModSkin,
                            _ => DagOwnerKind::AppSkin,
                        };
                        RomOwnerHeader::read(&mut src, owner)?.binding_count
                    };
                    let mut records = src;
                    let mut tree = RomTree::new(&mut src, count)?;
                    for _ in 0..tree.record_count() {
                        tree.read_record()?;
                    }
                    let bindings =
                        take(&mut src, count.checked_mul(ROM_BINDING_LEN).ok_or(INVALID)?)?;
                    let mut tree = RomTree::new(&mut records, count)?;
                    let mut hosts = crate::rom_abi::BindingHosts::new();
                    for index in 0..tree.record_count() {
                        let r = tree.read_record()?;
                        if kind == SectionKind::TemplateRom {
                            if hosts.visit(index, &r)?.is_none() {
                                continue;
                            }
                        } else if r.tag != RomRecordTag::Property {
                            continue;
                        }
                        for &reference in r.refs {
                            let offset = (u32::from_le_bytes(reference) as usize)
                                .checked_mul(ROM_BINDING_LEN)
                                .ok_or(INVALID)?;
                            let binding = SafeBytes::new(
                                bindings.slice(offset, ROM_BINDING_LEN).ok_or(INVALID)?,
                            );
                            if matches!(
                                binding.u16_le(10).map(|t| t & !NULLABLE_TYPE_BIT),
                                Some(TY_LENGTH_ID | TY_LINE_HEIGHT_ID)
                            ) && crate::rom_abi::symbol_text(
                                self.symbols,
                                binding.u32_le(0).ok_or(INVALID)?,
                            ) == Some("line_height")
                            {
                                required = true;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(if required {
            ABI_FEAT_ABSOLUTE_LINE_HEIGHT
        } else {
            0
        })
    }
    fn absolute(&self, role: BundleRole, unit: u32, bits: u32) -> Result<bool, LoadError> {
        if unit == TextStyleTokenSlots::LINE_HEIGHT_TAG_RATIO {
            return Ok(false);
        }
        if role == BundleRole::Mod && !self.mod_length(unit, bits) {
            return Err(BOUNDS);
        }
        Ok(true)
    }
    fn mod_length(&self, unit: u32, bits: u32) -> bool {
        if unit == LEN_TAG_STATIC_CALC {
            self.calcs.get(bits as usize) == Some(&true)
        } else {
            mod_line_height_pixels([(unit, f32::from_bits(bits))]).is_some()
        }
    }
}

#[test]
fn mod_line_height_admission_is_monotone_and_includes_all_terms() {
    for px in [
        f32::NEG_INFINITY,
        -1.,
        0.,
        7.99,
        8.,
        16.,
        192.,
        193.,
        f32::INFINITY,
        f32::NAN,
    ] {
        let ok = valid_line_height_pixels(BundleRole::Mod, px);
        assert_eq!(ok, (8.0..=192.).contains(&px));
        assert!(!ok || valid_line_height_pixels(BundleRole::App, px));
    }
    assert_eq!(
        mod_line_height_pixels([(LEN_TAG_DP, 16.), (LEN_TAG_REM, 2.)]),
        Some(48.)
    );
    assert_eq!(
        mod_line_height_pixels([(LEN_TAG_DP, 192.), (LEN_TAG_REM, 12.)]),
        None
    );
}
