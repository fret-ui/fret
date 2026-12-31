//! Bundle-local pool views and sparse host-token relocation.

use std::collections::{BTreeMap, BTreeSet};

use fret_core::{
    layout::Length,
    runtime::{ModRuntimeUsage, ThemeScopeDiff},
};
use fret_loader::{
    BundleRole, ImportedTokenSlotDesc, LEN_TAG_DP, LEN_TAG_PX, LEN_TAG_REM, LEN_TAG_VH,
    LEN_TAG_VMAX, LEN_TAG_VMIN, LEN_TAG_VW, LoadError, PoolRelocationBase, SafeBytes, SectionKind,
    StaticAdmissionSummary, blake3_64, verify_and_relocate_rom_ink, verify_static_rgba_slot,
};

use crate::runtime::FretBundle;

use super::rom::{self, Binding, INVALID, QUOTA, ReadRecord, Reader, Templates};

const TOKEN_ABI: LoadError = LoadError::TokenAbiMismatch;
const IMPORT_SCHEMA: u16 = 2;
const THEME_PAINT: u8 = 1;
const THEME_METRICS: u8 = 2;
const THEME_LAYOUT: u8 = 4;
const THEME_GEOMETRY: u8 = THEME_METRICS | THEME_LAYOUT;
const THEME_ALL: u8 = THEME_PAINT | THEME_GEOMETRY;
const THEME_EXPORTED: u8 = 1;
const THEME_HIGH_CONTRAST: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Token {
    pub(super) tag: u8,
    pub(super) words: [u32; 4],
}

// Host text has no ROM string index. Borrow it during projection and only
// retain an owned reference in the patch and in store readback keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum TokenValue<S> {
    Packed(Token),
    Text(S),
}

pub(super) type OwnedToken = TokenValue<std::sync::Arc<str>>;
pub(super) type ResolvedToken<'a> = TokenValue<&'a std::sync::Arc<str>>;

impl<S> TokenValue<S> {
    pub(super) fn tag(&self) -> u8 {
        match self {
            Self::Packed(token) => token.tag,
            Self::Text(_) => 9,
        }
    }

    pub(super) fn packed(self) -> Option<Token> {
        match self {
            Self::Packed(token) => Some(token),
            Self::Text(_) => None,
        }
    }
}

impl OwnedToken {
    fn borrow(&self) -> ResolvedToken<'_> {
        match self {
            Self::Packed(token) => TokenValue::Packed(*token),
            Self::Text(text) => TokenValue::Text(text),
        }
    }
}

pub(super) const INK_SENTINEL: u8 = 254;
pub(super) const TOKEN_REF: u8 = 255;
impl Token {
    pub(super) fn reference(self) -> Option<Address> {
        (self.tag == TOKEN_REF).then_some((self.words[0] as u16, (self.words[0] >> 16) as u16))
    }
    pub(super) fn bits(self) -> u64 {
        u64::from(self.words[0]) | u64::from(self.words[1]) << 32
    }

    fn theme_diff(self, bundle: &FretBundle) -> u8 {
        match self.tag {
            1 | 5 => THEME_GEOMETRY,
            2..=4 | 9 | 12 => THEME_ALL,
            10 if bundle
                .asset(self.words[0])
                .is_some_and(|asset| asset.kind == 4) =>
            {
                THEME_GEOMETRY
            }
            _ => THEME_PAINT,
        }
    }
}

pub(super) type Address = (u16, u16);

#[derive(Debug, Clone)]
pub(super) struct Theme {
    pub(super) patch_id: Option<u16>,
    pub(super) name: u32,
    pub(super) schema: u16,
    pub(super) values: BTreeMap<u16, Token>,
    pub(super) is_high_contrast: bool,
    diff: u8,
}

impl Theme {
    pub(super) fn include_diff(&self, diff: &mut ThemeScopeDiff) {
        include_schema(diff, self.schema, self.diff);
    }
}

pub(super) fn collect_contrast_guards(bundle: &FretBundle) -> rustc_hash::FxHashSet<u32> {
    let mut guards = rustc_hash::FxHashSet::default();
    for id in 0..bundle.dag_count() as u32 {
        if let Some(dag) = bundle.dag(id)
            && dag
                .ops
                .as_chunks::<8>()
                .0
                .iter()
                .any(|op| op[0] == fret_loader::OP_LOAD_PSEUDO_STATE && op[2..6] == [0; 4])
            && dag.sources().any(|source| {
                source.opcode == fret_loader::OP_LOAD_TOKEN && (source.a, source.b) == (1, 3)
            })
        {
            guards.insert(id);
        }
    }
    guards
}

fn contrast_body_geometry(
    guards: &rustc_hash::FxHashSet<u32>,
    owner: &rom::Owner,
    root: usize,
) -> Option<bool> {
    let body = owner.records.get(root)?;
    let mut guarded_until = 0;
    let mut geometry = false;
    for (index, record) in owner
        .records
        .iter()
        .enumerate()
        .take(body.end)
        .skip(root + 1)
    {
        if record.tag == rom::WHEN
            && owner
                .payload(record)
                .first()
                .is_some_and(|dag| guards.contains(dag))
        {
            guarded_until = guarded_until.max(record.end);
        }
        if index < guarded_until
            && (record.tag == rom::SKIN_SPREAD
                || owner
                    .refs(record)
                    .any(|binding| Pools::theme_geometry(binding.key)))
        {
            geometry = true;
            break;
        }
    }
    (guarded_until != 0).then_some(geometry)
}

pub(super) fn collect_contrast_bodies(
    rom: &Templates,
    guards: &rustc_hash::FxHashSet<u32>,
) -> rustc_hash::FxHashMap<(u16, usize), bool> {
    let mut bodies = rustc_hash::FxHashMap::default();
    if guards.is_empty() {
        return bodies;
    }
    for skin in rom.skins.values() {
        if let Some(owner) = rom.owners.get(&skin.owner)
            && let Some(geometry) = contrast_body_geometry(guards, owner, 0)
        {
            bodies.insert((owner.id, 0), geometry);
        }
    }
    for owner in rom.owners.values() {
        for (index, record) in owner.records.iter().enumerate() {
            if record.tag == rom::OVERRIDE_PART
                && let Some(geometry) = contrast_body_geometry(guards, owner, index)
            {
                bodies.insert((owner.id, index), geometry);
            }
        }
    }
    bodies
}

fn include_schema(diff: &mut ThemeScopeDiff, schema: u16, effects: u8) {
    let schema = usize::from(schema);
    let lane = schema / 64;
    let bit = 1 << (schema % 64);
    diff.paint |= effects & THEME_PAINT != 0;
    if effects & THEME_METRICS != 0 {
        diff.metrics[lane] |= bit;
    }
    if effects & THEME_LAYOUT != 0 {
        diff.layout[lane] |= bit;
    }
}

// Static length operands are shared by all instances of a binding. Token
// operands stay separate because the cascade can replace their units at runtime.
#[derive(Debug, Clone, Default)]
struct PoolUnits {
    clamps: Vec<u8>,
    calcs: Vec<u8>,
    metrics: Vec<u8>,
}

impl PoolUnits {
    fn read(bundle: &FretBundle) -> Result<Self, LoadError> {
        use fret_loader::{METRIC_LITERAL, TEXT_METRIC_RECORD_LEN, TEXT_METRICS_HEADER_LEN};
        let mut units = Self::default();
        if let Some(bytes) = bundle.section(SectionKind::SizingAndCalcPool) {
            let mut reader = Reader::new(bytes);
            let header = reader.record(16)?;
            let clamps = reader.take(header.count(0)?, 24)?;
            for _ in 0..header.count(4)? {
                let count = reader.record(4)?.byte(0)?;
                let mut mask = 0;
                for _ in 0..count {
                    let term = reader.record(8)?;
                    mask |= super::dirty::length_units(
                        u64::from(term.word(0)?) << 32 | u64::from(term.word(4)?),
                    );
                }
                units.calcs.push(mask);
            }
            for clamp in clamps.0.as_chunks::<24>().0 {
                let mut mask = 0;
                for operand in clamp.as_chunks::<8>().0 {
                    let raw = SafeBytes(operand);
                    // Intrinsic size keywords and token references have no literal units.
                    let tag = raw.word(4)?;
                    if !matches!(tag, 0..=2 | 7..=9) {
                        mask |= units.length((tag, raw.word(0)?));
                    }
                }
                units.clamps.push(mask);
            }
        }
        if let Some(bytes) = bundle.section(SectionKind::TextMetricsPool) {
            let mut reader = Reader::new(bytes);
            let count = reader.record(TEXT_METRICS_HEADER_LEN)?.count(0)?;
            for _ in 0..count {
                let record = reader.record(TEXT_METRIC_RECORD_LEN)?;
                let mut mask = 0;
                // Only font size and letter spacing are length columns.
                for offset in [8, 7 * 8] {
                    if record.byte(offset)? == METRIC_LITERAL {
                        mask |= units.length((
                            u32::from(record.byte(offset + 1)?),
                            record.word(offset + 4)?,
                        ));
                    }
                }
                units.metrics.push(mask);
            }
        }
        Ok(units)
    }

    fn length(&self, (tag, bits): (u32, u32)) -> u8 {
        if tag == fret_loader::LEN_TAG_STATIC_CALC {
            self.calcs
                .get(bits as usize)
                .copied()
                .unwrap_or(super::dirty::ALL_UNITS)
        } else {
            super::dirty::length_units(u64::from(tag) << 32 | u64::from(bits))
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct Pools {
    units: PoolUnits,
    pub(super) texture_paths: super::resources::TexturePaths,
    pub(super) tokens: BTreeMap<Address, Token>,
    pub(super) token_names: BTreeMap<String, Address>,
    token_keys: BTreeMap<Address, (u64, u64)>,
    pub(super) themes: BTreeMap<u64, Theme>,
    pub(super) contrast_guards: rustc_hash::FxHashSet<u32>,
    pub(super) contrast_bodies: rustc_hash::FxHashMap<(u16, usize), bool>,
    pub(super) exported: BTreeMap<u64, (Address, u8, u64)>,
    pub(super) imports: BTreeMap<u16, ImportedTokenSlotDesc>,
    pub(super) schema_count: u16,
    pub(super) counts: PoolRelocationBase,
    pub(super) text_styles: Vec<fret_loader::TextStyleTokenSlots>,
}

impl Pools {
    pub(super) fn binding_units(&self, binding: Binding) -> u8 {
        let masks = match binding.pool {
            1 => &self.units.clamps,
            2 => &self.units.calcs,
            5 => &self.units.metrics,
            // Ink and background image templates store no scaled lengths.
            // Image slice insets are already pixels.
            _ => return 0,
        };
        masks
            .get(binding.handle as usize)
            .copied()
            .unwrap_or(super::dirty::ALL_UNITS)
    }

    pub(super) fn token_units(&self, token: Token) -> u8 {
        match token.tag {
            1 => self.units.length((token.words[1], token.words[0])),
            12 => {
                let Some(style) = self.text_styles.get(token.words[0] as usize) else {
                    return 0;
                };
                let mut units = 0;
                if style.present_mask & (1 << 1) != 0 {
                    units |= self.units.length(style.font_size_parts);
                }
                if style.present_mask & (1 << 6) != 0 {
                    units |= self.units.length(style.letter_spacing_parts);
                }
                units
            }
            _ => 0,
        }
    }

    pub(super) fn matches_token_key(&self, address: Address, key: &str) -> bool {
        let key = key.trim_start_matches('$');
        let Some((schema, _)) = key.split_once('.') else {
            return false;
        };
        let Some(&(schema_hash, path_hash)) = self.token_keys.get(&address) else {
            return false;
        };
        schema_hash == blake3_64(schema.as_bytes())
            && path_hash == blake3_64(&key.as_bytes()[schema.len()..])
    }
    // Index the full body, including guards nested under an inactive parent.
    // The cascade then needs only one lookup per skin or caller override.
    pub(super) fn index_contrast_body(&mut self, owner: &rom::Owner, root: usize) {
        if let Some(geometry) = contrast_body_geometry(&self.contrast_guards, owner, root) {
            self.contrast_bodies.insert((owner.id, root), geometry);
        }
    }

    pub(super) fn theme_geometry(key: super::style::PropKey) -> bool {
        use fret_loader::schema::{BuiltinProp, CAP_LAYOUT, CAP_TYPOGRAPHY};
        key.builtin().is_some_and(|prop| {
            prop == BuiltinProp::Skin || prop.mod_caps() & (CAP_LAYOUT | CAP_TYPOGRAPHY) != 0
        })
    }

    // References forward the lookup to the next outer layer, even across
    // the row boundary. Only the end of the cascade may use schema defaults.
    pub(super) fn theme_layer(&self, name: u64, address: &mut Address) -> Option<Token> {
        let theme = self
            .themes
            .get(&name)
            .filter(|theme| theme.schema == address.0)?;
        let value = *theme.values.get(&address.1)?;
        if let Some(next) = value.reference() {
            *address = next;
            None
        } else {
            Some(value)
        }
    }

    pub(super) fn theme_override(&self, names: &[u64], address: &mut Address) -> Option<Token> {
        names
            .iter()
            .rev()
            .find_map(|&name| self.theme_layer(name, address))
    }

    pub(super) fn root_token<'a>(
        &self,
        names: &[u64],
        style: &'a super::RootStyle,
        mut address: Address,
    ) -> Option<ResolvedToken<'a>> {
        self.resolve_root_token(names, style, &mut address)
    }

    pub(super) fn resolve_root_token<'a>(
        &self,
        names: &[u64],
        style: &'a super::RootStyle,
        address: &mut Address,
    ) -> Option<ResolvedToken<'a>> {
        let (base, lexical) = names.split_at(names.len().saturating_sub(style.lexical_count));
        self.theme_override(lexical, address)
            .map(TokenValue::Packed)
            .or_else(|| {
                style
                    .patch
                    .as_ref()?
                    .get(address)
                    .map(|(_, token)| token.borrow())
            })
            .or_else(|| self.theme_override(base, address).map(TokenValue::Packed))
            .or_else(|| self.tokens.get(address).copied().map(TokenValue::Packed))
    }

    pub(super) fn theme_delta(
        &self,
        (before, old): (&[u64], &super::RootStyle),
        (after, new): (&[u64], &super::RootStyle),
    ) -> smallvec::SmallVec<[Address; 8]> {
        let mut addresses: smallvec::SmallVec<[_; 8]> = before
            .iter()
            .chain(after)
            .filter_map(|name| self.themes.get(name))
            .flat_map(|theme| theme.values.keys().map(|&slot| (theme.schema, slot)))
            .collect();
        for patch in [&old.patch, &new.patch].into_iter().flatten() {
            addresses.extend(patch.keys().copied());
        }
        addresses.sort_unstable();
        addresses.dedup();
        addresses.retain(|&mut address| {
            self.root_token(before, old, address) != self.root_token(after, new, address)
        });
        addresses
    }

    pub(super) fn theme_coverage(&self, names: &[u64]) -> [u64; 4] {
        self.theme_mask(names, |_| true)
    }

    pub(super) fn theme_contrast(&self, names: &[u64]) -> [u64; 4] {
        self.theme_mask(names, |theme| theme.is_high_contrast)
    }

    fn theme_mask(&self, names: &[u64], include: impl Fn(&Theme) -> bool) -> [u64; 4] {
        let mut mask = [0; 4];
        for theme in names.iter().filter_map(|name| self.themes.get(name)) {
            if !include(theme) {
                continue;
            }
            let schema = usize::from(theme.schema);
            mask[schema / 64] |= 1 << (schema % 64);
        }
        mask
    }

    pub(super) fn changed_tokens(&self, next: &Self) -> Option<Vec<Address>> {
        let mut changed = Vec::new();
        compare_tokens(&self.tokens, &next.tokens, |address, before, after| {
            if self.token_changed(next, before, after) {
                changed.push(address);
            }
        })?;
        if self.themes.len() != next.themes.len() {
            return None;
        }
        for ((name, before), (next_name, after)) in self.themes.iter().zip(&next.themes) {
            if (name, before.schema, before.diff) != (next_name, after.schema, after.diff)
                || before.is_high_contrast != after.is_high_contrast
            {
                return None;
            }
            compare_tokens(
                &before.values,
                &after.values,
                |slot, before_token, after_token| {
                    if self.token_changed(next, before_token, after_token) {
                        changed.push((before.schema, slot));
                    }
                },
            )?;
        }
        changed.sort_unstable();
        changed.dedup();
        Some(changed)
    }

    fn token_changed(&self, next: &Self, before: Token, after: Token) -> bool {
        if before.tag == 12 {
            self.text_styles.get(before.words[0] as usize)
                != next.text_styles.get(after.words[0] as usize)
        } else {
            before != after
        }
    }

    pub(super) fn read(
        bundle: &FretBundle,
        rom: &Templates,
        schema_names: &[&str],
        allow_hdr: bool,
    ) -> Result<Self, LoadError> {
        let sizing = counters::<2>(bundle, SectionKind::SizingAndCalcPool);
        let paint = counters::<3>(bundle, SectionKind::InkAndGradient);
        let metrics = counters::<1>(bundle, SectionKind::TextMetricsPool);
        let resources = counters::<2>(bundle, SectionKind::AssetAndFontTable);
        let mut pools = Self {
            units: PoolUnits::read(bundle)?,
            texture_paths: super::resources::TexturePaths::read(bundle),
            counts: PoolRelocationBase {
                static_ink_base: paint[0],
                static_grad_base: paint[1],
                bg_image_base: paint[2],
                text_metrics_base: metrics[0],
                sizing_clamp_base: sizing[0],
                calc_base: sizing[1],
                skin_lut_base: rom.skin_luts,
                keyframe_base: rom.keyframes,
                dag_base: counters::<1>(bundle, SectionKind::FlatExprDag)[0],
                font_base: resources[1],
                asset_base: resources[0],
                type_base: u16::try_from(counters::<1>(bundle, SectionKind::TypeAndSchemaTable)[0])
                    .map_err(|_| QUOTA)?,
            },
            ..Self::default()
        };
        pools.read_schema(bundle, schema_names)?;
        // The compiler pairs a zero-mask pseudo read with the host preference.
        // Index the verified guards once, including bundles without token tables.
        pools.contrast_guards = collect_contrast_guards(bundle);
        pools.contrast_bodies = collect_contrast_bodies(rom, &pools.contrast_guards);
        let Some(bytes) = bundle.section(SectionKind::RawTokenTables) else {
            pools.link_patches(bundle)?;
            return Ok(pools);
        };
        let mut r = Reader::new(bytes);
        let header = r.record(16)?;
        if !header.is_all_zero(8, 16) || header.word(0)? != u32::from(pools.schema_count) {
            return Err(TOKEN_ABI);
        }
        for _ in 0..header.count(0)? {
            let schema = r.record(8)?;
            let id = schema.short(0)?;
            if !(2..=255).contains(&id)
                || schema.short(2)? != 0
                || (bundle.header().role == BundleRole::Mod && id == IMPORT_SCHEMA)
            {
                return Err(TOKEN_ABI);
            }
            for _ in 0..schema.count(4)? {
                let (slot, token) = read_token(&mut r, bundle, allow_hdr, &mut pools.text_styles)?;
                if pools.tokens.insert((id, slot), token).is_some() {
                    return Err(TOKEN_ABI);
                }
            }
        }
        for _ in 0..header.count(4)? {
            let theme = r.record(12)?;
            let name_id = theme.word(0)?;
            let name = bundle.string(name_id).ok_or(INVALID)?;
            let schema = theme.short(4)?;
            if theme.byte(6)? & !THEME_ALL != 0
                || theme.byte(7)? & !(THEME_EXPORTED | THEME_HIGH_CONTRAST) != 0
                || !(2..=255).contains(&schema)
            {
                return Err(TOKEN_ABI);
            }
            let mut values = BTreeMap::new();
            let mut diff = 0;
            for _ in 0..theme.count(8)? {
                let (id, token) = read_token(&mut r, bundle, allow_hdr, &mut pools.text_styles)?;
                let tag = if bundle.header().role == BundleRole::Mod && schema == IMPORT_SCHEMA {
                    pools.imports.get(&id).map(|imp| imp.expected_type_tag)
                } else {
                    pools.tokens.get(&(schema, id)).map(|slot| slot.tag)
                };
                if tag != Some(token.tag) || values.insert(id, token).is_some() {
                    return Err(TOKEN_ABI);
                }
                diff |= token.theme_diff(bundle);
            }
            if pools
                .themes
                .insert(
                    blake3_64(name.as_bytes()),
                    Theme {
                        patch_id: None,
                        name: name_id,
                        schema,
                        is_high_contrast: theme.byte(7)? & THEME_HIGH_CONTRAST != 0,
                        values,
                        diff,
                    },
                )
                .is_some()
            {
                return Err(TOKEN_ABI);
            }
        }
        r.done()?;
        pools.link_patches(bundle)?;
        Ok(pools)
    }

    fn link_patches(&mut self, bundle: &FretBundle) -> Result<(), LoadError> {
        use fret_loader::ThemePatchValueKind as Kind;
        for context in bundle.theme_patches() {
            let schema = context.schema_id;
            if !(2..=255).contains(&schema) {
                return Err(TOKEN_ABI);
            }
            let mut theme = Theme {
                name: rom::NO_REF,
                patch_id: Some(context.context_id.raw()),
                schema,
                values: BTreeMap::new(),
                diff: context.diff_mask,
                is_high_contrast: context.flags & fret_loader::THEME_PATCH_FLAG_HIGH_CONTRAST != 0,
            };
            for entry in bundle.theme_patch(context.context_id).ok_or(INVALID)? {
                let tag = entry.slot_type_tag;
                let raw = entry.payload[0];
                let token = match entry.value_kind {
                    Kind::ConstScalar => Token {
                        tag,
                        words: entry.payload,
                    },
                    Kind::StaticUserTokenRef => {
                        if self
                            .tokens
                            .get(&(raw as u16, (raw >> 16) as u16))
                            .is_none_or(|t| t.tag != tag)
                        {
                            return Err(TOKEN_ABI);
                        }
                        Token {
                            tag: TOKEN_REF,
                            words: entry.payload,
                        }
                    }
                    Kind::StaticInkSlot => {
                        let ink = fret_loader::InkSlotId(raw);
                        if let Some((schema, slot)) = ink.as_token() {
                            if self
                                .tokens
                                .get(&(schema.into(), slot))
                                .is_none_or(|t| t.tag != tag)
                            {
                                return Err(TOKEN_ABI);
                            }
                            Token {
                                tag: TOKEN_REF,
                                words: [u32::from(schema) | (u32::from(slot) << 16), 0, 0, 0],
                            }
                        } else if ink.as_sentinel().is_some() {
                            Token {
                                tag: INK_SENTINEL,
                                words: entry.payload,
                            }
                        } else {
                            if let Some((dynamic, index)) = ink.gradient_slot() {
                                if dynamic {
                                    return Err(TOKEN_ABI);
                                }
                                Token {
                                    tag,
                                    words: bundle
                                        .gradient_first_ink(index as u32)
                                        .ok_or(TOKEN_ABI)?
                                        .map(f32::to_bits),
                                }
                            } else {
                                Token {
                                    tag,
                                    words: bundle
                                        .solid_ink(raw)
                                        .ok_or(TOKEN_ABI)?
                                        .map(f32::to_bits),
                                }
                            }
                        }
                    }
                };
                if (token.tag != tag && !matches!(token.tag, INK_SENTINEL | TOKEN_REF))
                    || self.tokens.get(&(schema, entry.target_slot)).map(|t| t.tag) != Some(tag)
                    || (token.tag == 9 && bundle.string(token.words[0]).is_none())
                {
                    return Err(TOKEN_ABI);
                }
                theme.diff |= token.theme_diff(bundle);
                theme.values.insert(entry.target_slot, token);
            }
            if self.themes.insert(context.canonical_hash, theme).is_some() {
                return Err(TOKEN_ABI);
            }
        }
        Ok(())
    }

    fn read_schema(&mut self, bundle: &FretBundle, names: &[&str]) -> Result<(), LoadError> {
        let Some(section) = bundle.section(SectionKind::TypeAndSchemaTable) else {
            return Ok(());
        };
        let mut r = Reader::new(section);
        let header = r.record(16)?;
        r.take(header.count(0)?, 12)?;
        r.take(header.count(4)?, 2)?;
        r.take(header.count(4)?.div_ceil(8), 1)?;
        self.schema_count = u16::try_from(header.count(8)?)
            .ok()
            .filter(|&v| v <= 254)
            .ok_or(QUOTA)?;
        let mut previous = 1;
        for _ in 0..self.schema_count {
            let schema = r.record(32)?;
            let name_hash = schema.quad(16)?;
            let id = schema.short(24)?;
            let flags = schema.short(26)?;
            if id <= previous || id > 255 || flags > 1 {
                return Err(TOKEN_ABI);
            }
            previous = id;
            let name = names.iter().find(|n| blake3_64(n.as_bytes()) == name_hash);
            for raw in r.take(schema.count(28)?, 16)?.0.as_chunks::<16>().0 {
                let field = SafeBytes(raw);
                let path = bundle.string(field.word(0)?).ok_or(INVALID)?;
                let slot = field.short(4)?;
                let tag = field.byte(6)?;
                let ty_hash = field.quad(8)?;
                self.token_keys
                    .insert((id, slot), (name_hash, blake3_64(path.as_bytes())));
                if tag > 12 || field.byte(7)? != 0 {
                    return Err(TOKEN_ABI);
                }
                if let Some(name) = name {
                    self.token_names.insert(format!("{name}{path}"), (id, slot));
                }
                if let Some(name) = name.filter(|_| flags == 1) {
                    let path_hash = blake3_64(format!("{name}{path}").as_bytes());
                    if self
                        .exported
                        .insert(path_hash, ((id, slot), tag, ty_hash))
                        .is_some()
                    {
                        return Err(TOKEN_ABI);
                    }
                }
            }
        }
        for raw in r.take(header.count(12)?, 24)?.0.as_chunks::<24>().0 {
            let import = ImportedTokenSlotDesc::decode_24b(raw)?;
            if bundle.header().role != BundleRole::Mod
                || self.imports.insert(import.local_slot, import).is_some()
            {
                return Err(TOKEN_ABI);
            }
        }
        r.done()
    }

    /// Resolve table imports only against explicitly granted public host externs.
    pub(super) fn table_imports(
        &self,
        host: &super::HostBus,
        store: &crate::DataStore,
        bundle: &FretBundle,
        mod_to_host_types: &mut BTreeMap<u16, u16>,
    ) -> Result<BTreeMap<u16, u16>, LoadError> {
        use fret_loader::{EXTERN_FLAG_EXPORTED_TABLE, NominalTypeKind, SLOT_TYPE_TAG_KEYED_TABLE};
        self.imports
            .iter()
            .filter(|(_, d)| d.expected_type_tag == SLOT_TYPE_TAG_KEYED_TABLE)
            .map(|(&id, desc)| {
                let (&slot, external) = host
                    .externs
                    .iter()
                    .find(|(_, e)| {
                        e.descriptor.key_hash == desc.slot_path_hash
                            && e.descriptor.flags & EXTERN_FLAG_EXPORTED_TABLE != 0
                    })
                    .ok_or(TOKEN_ABI)?;
                let ty = &external.contract.bundle_type;
                if store.privacy(external.path) == Some(crate::PathPrivacy::Secret)
                    || !external.contract.read_only
                    || ty.bundle.nominal_kind(ty.ty) != Some(NominalTypeKind::KeyedTable)
                    || bundle.nominal_kind(desc.local_type_id) != Some(NominalTypeKind::KeyedTable)
                    || !super::match_type_graph(
                        &ty.bundle,
                        ty.ty,
                        bundle,
                        desc.local_type_id,
                        |host, local| *mod_to_host_types.entry(local).or_insert(host) == host,
                    )
                {
                    return Err(TOKEN_ABI);
                }
                fret_loader::verify_imported_token_slot(
                    *desc,
                    SLOT_TYPE_TAG_KEYED_TABLE,
                    external.descriptor.type_layout_hash,
                    |_| None,
                )?;
                Ok((id, slot))
            })
            .collect()
    }

    pub(super) fn relocate_imports(
        &self,
        host: &Self,
        bundle: &FretBundle,
    ) -> Result<BTreeMap<u16, Address>, LoadError> {
        self.imports
            .iter()
            .filter(|(_, desc)| desc.expected_type_tag != fret_loader::SLOT_TYPE_TAG_KEYED_TABLE)
            .map(|(&id, desc)| {
                let &(address, tag, abi) =
                    host.exported.get(&desc.slot_path_hash).ok_or(TOKEN_ABI)?;
                fret_loader::verify_imported_token_slot(*desc, tag, abi, |ty| {
                    bundle.token_enum_hash(ty)
                })?;
                Ok((id, address))
            })
            .collect()
    }

    pub(super) fn verify_bindings<'a>(
        &self,
        bindings: impl Iterator<Item = &'a Binding>,
        base: PoolRelocationBase,
        imports: &BTreeMap<u16, Address>,
    ) -> Result<(), LoadError> {
        for binding in bindings {
            let handle = binding.handle;
            match binding.pool {
                0 if handle == 0 => {}
                1 if handle < self.counts.sizing_clamp_base => {}
                2 if handle < self.counts.calc_base => {}
                3 => {
                    verify_and_relocate_rom_ink(
                        fret_loader::InkSlotId(handle),
                        true,
                        self.counts.static_ink_base,
                        self.counts.static_grad_base,
                        &base,
                        |schema, slot| {
                            let local = (u16::from(schema), slot);
                            if let Some(token) = self.tokens.get(&local) {
                                return (token.tag == 0).then_some((schema, slot));
                            }
                            let &(host_schema, host_slot) = imports
                                .get(&slot)
                                .filter(|_| u16::from(schema) == IMPORT_SCHEMA)?;
                            let row = self.imports.get(&slot)?;
                            (row.expected_type_tag == 0)
                                .then_some((u8::try_from(host_schema).ok()?, host_slot))
                        },
                    )?;
                }
                4 if handle < self.counts.bg_image_base => {}
                5 if handle < self.counts.text_metrics_base => {}
                _ => return Err(LoadError::ModPolicyOrBoundsViolation),
            }
        }
        Ok(())
    }

    pub(super) fn value(&self, schema: u16, slot: u16, theme: Option<u64>) -> Option<Token> {
        theme
            .and_then(|name| self.themes.get(&name))
            .filter(|theme| theme.schema == schema)
            .and_then(|theme| theme.values.get(&slot))
            .or_else(|| self.tokens.get(&(schema, slot)))
            .copied()
    }
}

fn compare_tokens<K: Copy + Eq>(
    before: &BTreeMap<K, Token>,
    after: &BTreeMap<K, Token>,
    mut compare: impl FnMut(K, Token, Token),
) -> Option<()> {
    if before.len() != after.len() {
        return None;
    }
    for ((&key, &old), (&next_key, &next)) in before.iter().zip(after) {
        if (key, old.tag) != (next_key, next.tag) {
            return None;
        }
        compare(key, old, next);
    }
    Some(())
}

fn read_token(
    r: &mut Reader<'_>,
    bundle: &FretBundle,
    allow_hdr: bool,
    text_styles: &mut Vec<fret_loader::TextStyleTokenSlots>,
) -> Result<(u16, Token), LoadError> {
    let header = r.record(4)?;
    let tag = header.byte(2)?;
    if tag > 12 || header.byte(3)? != 0 {
        return Err(TOKEN_ABI);
    }
    let raw = r.record(16)?;
    let mut words = [raw.word(0)?, raw.word(4)?, raw.word(8)?, raw.word(12)?];
    if tag == 0 {
        verify_static_rgba_slot(words.map(f32::from_bits), bundle.header().role, allow_hdr)?;
    }
    if tag == 12 {
        let mut slots = [words, [0; 4], [0; 4], [0; 4]];
        for slot in &mut slots[1..] {
            let row = r.record(16)?;
            *slot = [row.word(0)?, row.word(4)?, row.word(8)?, row.word(12)?];
        }
        let style = fret_loader::TextStyleTokenSlots::decode_verify_and_relocate(
            slots,
            bundle.font_count(),
            u32::MAX,
            &PoolRelocationBase::default(),
            bundle.header().role,
            |id| bundle.locale(id).map(|_| id),
            |id| bundle.calc_flags(id),
        )?;
        words = [
            u32::try_from(text_styles.len()).map_err(|_| QUOTA)?,
            0,
            0,
            0,
        ];
        text_styles.push(style);
    }
    if tag == 9 && bundle.string(words[0]).is_none() {
        return Err(TOKEN_ABI);
    }
    Ok((header.short(0)?, Token { tag, words }))
}

fn counters<const N: usize>(bundle: &FretBundle, kind: SectionKind) -> [u32; N] {
    bundle.section(kind).map_or([0; N], |section| {
        std::array::from_fn(|i| SafeBytes(section).u32_le(i * 4).unwrap_or(0))
    })
}

pub(super) fn advance(
    base: PoolRelocationBase,
    counts: PoolRelocationBase,
) -> Result<PoolRelocationBase, LoadError> {
    macro_rules! add {
        ($field:ident, $max:expr) => {
            base.$field
                .checked_add(counts.$field)
                .filter(|&n| n <= $max)
                .ok_or(QUOTA)?
        };
    }
    Ok(PoolRelocationBase {
        static_ink_base: add!(static_ink_base, 1 << 30),
        static_grad_base: add!(static_grad_base, 1 << 29),
        bg_image_base: add!(bg_image_base, u32::MAX),
        text_metrics_base: add!(text_metrics_base, u32::MAX),
        sizing_clamp_base: add!(sizing_clamp_base, fret_loader::CALC_POOL_INDEX_MASK + 1),
        calc_base: add!(calc_base, fret_loader::CALC_POOL_INDEX_MASK + 1),
        skin_lut_base: add!(skin_lut_base, u32::MAX),
        keyframe_base: add!(keyframe_base, u32::MAX),
        dag_base: add!(dag_base, u32::MAX),
        font_base: add!(font_base, u32::MAX),
        asset_base: add!(asset_base, u32::MAX),
        type_base: add!(type_base, 0x8000 - fret_loader::FIRST_NOMINAL_TYPE_ID),
    })
}

pub(super) fn length(bits: u64, density: super::vm::UnitScale) -> Option<Length> {
    let number = f32::from_bits(bits as u32);
    let length = match (bits >> 32) as u32 {
        LEN_TAG_PX => Length::Px(number),
        LEN_TAG_DP => Length::Px(number * density.dp),
        LEN_TAG_REM => Length::Rem(number * density.rem),
        6 => Length::Percent(number),
        LEN_TAG_VW => Length::Vw(number),
        LEN_TAG_VH => Length::Vh(number),
        LEN_TAG_VMIN => Length::Vmin(number),
        LEN_TAG_VMAX => Length::Vmax(number),
        _ => return None,
    };
    number.is_finite().then_some(length)
}

pub(super) fn derive_mod_minimum(
    bundle: &FretBundle,
    rom: &Templates,
    overrides: &[rom::Override],
    profile: &fret_loader::MountProfile,
) -> Result<(StaticAdmissionSummary, BTreeMap<u32, ModRuntimeUsage>), LoadError> {
    use fret_loader::*;
    let mut minimum = StaticAdmissionSummary {
        concurrent_anim_tracks: overrides
            .iter()
            .try_fold(
                u16::try_from(rom.tracks).map_err(|_| QUOTA)?,
                |sum, entry| sum.checked_add(u16::from(entry.peak)),
            )
            .ok_or(QUOTA)?,
        ..Default::default()
    };
    let mut dynamic = BTreeMap::new();
    let groups = || {
        rom.owners
            .values()
            .chain(overrides.iter().map(|part| &part.owner))
    };
    let static_dags: BTreeSet<_> = groups()
        .flat_map(|owner| &owner.bindings)
        .filter_map(|b| (b.pool != 0).then_some(b.dag))
        .collect();
    for id in 0..counters::<1>(bundle, SectionKind::FlatExprDag)[0] {
        if static_dags.contains(&id) {
            continue;
        }
        let dag = bundle.dag(id).ok_or(INVALID)?;
        let mut usage = ModRuntimeUsage::default();
        for &[op, flags, _, _, _, _, lo, hi] in dag.ops.as_chunks::<8>().0 {
            let mode = u16::from_le_bytes([lo, hi]);
            let length = builtin_coarse_ty(TY_LENGTH_ID) == Some((flags >> 3) & 0x0f);
            let (count, per_instance) = match op {
                OP_PURE_COLOR_OP => (&mut minimum.dynamic_ink_slots, &mut usage.dynamic_ink_slots),
                OP_BUILD_GRADIENT => (
                    &mut minimum.dynamic_gradient_slots,
                    &mut usage.dynamic_gradient_slots,
                ),
                OP_PURE_ARITH if length && mode <= 3 && flags & 7 == 3 => (
                    &mut minimum.dynamic_clamp_calc_slots,
                    &mut usage.dynamic_clamp_calc_slots,
                ),
                OP_PURE_CLAMP | OP_CONSTRUCT_SIZE if length && flags & 7 == 7 => (
                    &mut minimum.dynamic_clamp_calc_slots,
                    &mut usage.dynamic_clamp_calc_slots,
                ),
                _ => continue,
            };
            *count = count.checked_add(1).ok_or(QUOTA)?;
            *per_instance += 1;
        }
        if usage != ModRuntimeUsage::default() {
            dynamic.insert(id, usage);
        }
    }
    for binding in groups().flat_map(|owner| &owner.bindings) {
        let property = bundle.string(binding.name).ok_or(INVALID)?;
        if matches!(property, "backdrop_blur" | "filter_blur") {
            let radius = static_scalar(bundle, *binding)
                .map_or(
                    Some(profile.max_mod_blur_radius_dp.min(64.0)),
                    |(ty, bits)| {
                        let value = f32::from_bits(bits as u32);
                        (ty == TY_LENGTH_ID
                            && matches!((bits >> 32) as u32, LEN_TAG_DP | LEN_TAG_PX)
                            && (0.0..=64.0).contains(&value))
                        .then_some(value)
                    },
                )
                .ok_or(LoadError::ModPolicyOrBoundsViolation)?;
            minimum.max_blur_radius_dp = minimum.max_blur_radius_dp.max(radius);
            if radius > 0.0 {
                minimum.offscreen_layers = minimum.offscreen_layers.checked_add(1).ok_or(QUOTA)?;
            }
        }
        let resting = match property {
            "isolation" => "auto",
            "blend_mode" => "src_over",
            "mask" => "none",
            _ => continue,
        };
        if static_scalar(bundle, *binding)
            .is_none_or(|(_, bits)| bits != blake3_64(resting.as_bytes()))
        {
            minimum.offscreen_layers = minimum.offscreen_layers.checked_add(1).ok_or(QUOTA)?;
        }
    }
    Ok((minimum, dynamic))
}

fn static_scalar(bundle: &FretBundle, binding: Binding) -> Option<(u16, u64)> {
    let dag = bundle.dag(binding.dag)?;
    let op = SafeBytes(dag.ops.as_chunks::<8>().0.last()?);
    if op.u8_at(0)? != fret_loader::OP_CONST_SCALAR {
        return None;
    }
    let constant = bundle.constant(dag.const_base.checked_add(u32::from(op.u16_le(2)?))?)?;
    let crate::runtime::bundle::ConstantValue::Bits(bits) = constant.value else {
        return None;
    };
    Some((constant.ty, bits))
}

#[cfg(all(test, feature = "source"))]
mod wave_r1a_tests {
    use super::*;

    #[test]
    fn theme_color_and_length_use_distinct_invalidation_bits() {
        let bundle = FretBundle::compile_single_module(
            r##"@fret(1)
tokens Palette { accent: Color = #f00; space: Length = 4dp }
theme color_only @high_contrast for Palette { accent = #0f0 }
theme length_only for Palette { space = 8dp }
export component App() { frame }
"##,
        )
        .unwrap();
        let templates = Templates::read(&bundle).unwrap();
        let pools = Pools::read(&bundle, &templates, &[], false).unwrap();
        let mut bytes = Reader::new(bundle.section(SectionKind::RawTokenTables).unwrap());
        assert_eq!(bytes.record(16).unwrap().count(0), Ok(1));
        let schema = bytes.record(8).unwrap();
        let schema_id = schema.short(0).unwrap();
        bytes.take(schema.count(4).unwrap(), 20).unwrap();

        for _ in 0..2 {
            let header = bytes.record(12).unwrap();
            let name = bundle.string(header.word(0).unwrap()).unwrap();
            let (expected, diff) = match name {
                "color_only" => (1, ThemeScopeDiff::PAINT),
                "length_only" => {
                    let mut diff = ThemeScopeDiff::default();
                    let schema = usize::from(schema_id);
                    diff.metrics[schema / 64] = 1 << (schema % 64);
                    diff.layout = diff.metrics;
                    (2 | 4, diff)
                }
                _ => panic!("unexpected theme {name}"),
            };
            assert_eq!(header.byte(6), Ok(expected));
            assert_eq!(
                header.byte(7).unwrap() & THEME_HIGH_CONTRAST != 0,
                name == "color_only"
            );
            assert_eq!(
                pools.themes[&blake3_64(name.as_bytes())].is_high_contrast,
                name == "color_only"
            );
            let mut projected = ThemeScopeDiff::default();
            pools.themes[&blake3_64(name.as_bytes())].include_diff(&mut projected);
            assert_eq!(projected, diff, "{name}");
            bytes.take(header.count(8).unwrap(), 20).unwrap();
        }
        bytes.done().unwrap();
    }
}
