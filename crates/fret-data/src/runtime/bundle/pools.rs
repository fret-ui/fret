use fret_loader::{
    ASSET_TABLE_FLAG_FACE_INDICES, BG_IMAGE_TEMPLATE_LEN, BgImageTemplateDesc, BundleRole,
    CALC_POOL_INDEX_MASK, GRADIENT_TEMPLATE_LEN, GradientTemplateDesc, LEN_TAG_DP, LEN_TAG_PX,
    LEN_TAG_REM, LEN_TAG_STATIC_CALC, LEN_TAG_VMAX, LEN_TAG_VW, LoadError, MAX_TTC_FONTS,
    MountProfile, PoolRelocationBase, SafeBytes, StaticAdmissionSummary, TextStyleTokenSlots,
};

use super::{BOUNDS, CAPACITY, INVALID, symbols::verify_literal_length, take, verify_rgba};

const ASSET_WIDTH: usize = 32;
const PERCENT: u32 = 6;
const TOKEN_LENGTH: u32 = 9;
const TOKEN_ABI: LoadError = LoadError::TokenAbiMismatch;

/// Static metadata for a content-addressed asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetDescriptor {
    pub(crate) digest: [u8; 16],
    pub(crate) path_id: u32,
    pub(crate) byte_len: u32,
    pub(crate) decoded_bytes: u32,
    pub(crate) kind: u8,
}

impl AssetDescriptor {
    /// Records an asset table entry with its encoded and declared decoded sizes.
    pub const fn new(
        digest: [u8; 16],
        path_id: u32,
        byte_len: u32,
        decoded_bytes: u32,
        kind: u8,
    ) -> Self {
        Self {
            digest,
            path_id,
            byte_len,
            decoded_bytes,
            kind,
        }
    }

    crate::macros::accessors! {
        /// BLAKE3-128 of the asset payload.
        pub [const] fn digest(&self) -> [u8; 16] = self.digest;
        /// String-pool ID for the asset's relative path.
        pub [const] fn path_id(&self) -> u32 = self.path_id;
        /// Encoded payload size in bytes.
        pub [const] fn byte_len(&self) -> u32 = self.byte_len;
        /// Declared decoded size. The mounting host probes the actual payload before use.
        pub [const] fn decoded_bytes(&self) -> u32 = self.decoded_bytes;
        /// ABI asset kind (`1` icon, `2` image, `3` cue, `4` font, `5` cursor).
        pub [const] fn kind(&self) -> u8 = self.kind;
    }

    crate::macros::refinements! {
        [const] fn with_decoded_bytes(decoded_bytes: u32);
    }

    fn decode(raw: &[u8]) -> Option<Self> {
        let bytes = SafeBytes::new(raw);
        let kind = bytes.u8_at(28)?;
        let byte_len = bytes.u32_le(20)?;
        if !(1..=5).contains(&kind) || byte_len == 0 || !bytes.is_all_zero(29, 32) {
            return None;
        }
        Some(Self {
            digest: bytes.bytes16(0)?,
            path_id: bytes.u32_le(16)?,
            byte_len,
            decoded_bytes: bytes.u32_le(24)?,
            kind,
        })
    }
}

/// Reference to one font face declared inside `0x03 AssetAndFontTable`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct FontAssetRef {
    /// Bundle-local asset ID (always `kind == 4`).
    pub asset_id: u32,
    /// Zero-based face index inside a `.ttc`/`.otc` collection (`0` for standalone fonts).
    pub face_index: u32,
}

impl FontAssetRef {
    /// Constructs a font face reference for `asset_id` and `face_index`.
    pub const fn new(asset_id: u32, face_index: u32) -> Self {
        Self {
            asset_id,
            face_index,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct AssetPool {
    pub(super) asset_count: u32,
    pub(super) font_count: u32,
    pub(super) has_face_indices: bool,
}

impl AssetPool {
    pub(super) fn decode<'a>(
        section: Option<(&[u8], u32)>,
        string: impl Fn(u32) -> Option<&'a str>,
    ) -> Result<(Self, StaticAdmissionSummary), LoadError> {
        let mut minimum = StaticAdmissionSummary::default();
        let Some((mut remaining, count)) = section else {
            return Ok((Self::default(), minimum));
        };
        let header = SafeBytes::new(take(&mut remaining, 1, 16).ok_or(INVALID)?);
        let flags = header.u32_le(8).ok_or(INVALID)?;
        if header.u32_le(0) != Some(count)
            || (flags & !ASSET_TABLE_FLAG_FACE_INDICES) != 0
            || !header.is_all_zero(12, 16)
        {
            return Err(INVALID);
        }
        let has_face_indices = (flags & ASSET_TABLE_FLAG_FACE_INDICES) != 0;
        let font_count = header.u32_le(4).ok_or(INVALID)?;
        let assets = take(&mut remaining, count as usize, ASSET_WIDTH).ok_or(INVALID)?;
        let metrics = take(&mut remaining, font_count as usize, 16).ok_or(INVALID)?;
        for record in assets.as_chunks::<ASSET_WIDTH>().0 {
            let asset = AssetDescriptor::decode(record).ok_or(INVALID)?;
            if !string(asset.path_id).is_some_and(relative_asset_path) {
                return Err(INVALID);
            }
            let total = if asset.kind == 4 {
                // The ABI uses the font file size as its cold accounting floor.
                if asset.decoded_bytes < asset.byte_len {
                    return Err(BOUNDS);
                }
                &mut minimum.font_atlas_bytes
            } else {
                &mut minimum.texture_atlas_bytes
            };
            *total = total.checked_add(asset.decoded_bytes).ok_or(CAPACITY)?;
        }
        for metric in metrics.as_chunks::<16>().0 {
            let metric = SafeBytes::new(metric);
            let units = metric.f32_le(12).ok_or(INVALID)?;
            if !(16.0..=16384.0).contains(&units)
                || units.fract() != 0.0
                || !(0..12)
                    .step_by(4)
                    .all(|offset| metric.f32_le(offset).is_some_and(f32::is_finite))
            {
                return Err(BOUNDS);
            }
        }
        for _ in 0..font_count {
            let font = SafeBytes::new(take(&mut remaining, 1, 12).ok_or(INVALID)?);
            let files = font.u32_le(4).ok_or(INVALID)? as usize;
            let fallbacks = font.u32_le(8).ok_or(INVALID)? as usize;
            let file_ids = take(&mut remaining, files, 4).ok_or(INVALID)?;
            if has_face_indices {
                // Optional per-face index table immediately follows `file_ids` before `fallback_ids`.
                let face_indices = take(&mut remaining, files, 4).ok_or(INVALID)?;
                for &raw in face_indices.as_chunks::<4>().0 {
                    if u32::from_le_bytes(raw) >= MAX_TTC_FONTS {
                        return Err(BOUNDS);
                    }
                }
            }
            let fallback_ids = take(&mut remaining, fallbacks, 4).ok_or(INVALID)?;
            if files == 0 || string(font.u32_le(0).ok_or(INVALID)?).is_none() {
                return Err(INVALID);
            }
            for &id in file_ids.as_chunks::<4>().0 {
                let id = u32::from_le_bytes(id);
                let asset = usize::try_from(id)
                    .ok()
                    .and_then(|id| id.checked_mul(ASSET_WIDTH));
                if asset.and_then(|offset| SafeBytes::new(assets).u8_at(offset + 28)) != Some(4) {
                    return Err(INVALID);
                }
            }
            for &id in fallback_ids.as_chunks::<4>().0 {
                string(u32::from_le_bytes(id)).ok_or(INVALID)?;
            }
        }
        if !remaining.is_empty() {
            return Err(INVALID);
        }
        Ok((
            Self {
                asset_count: count,
                font_count,
                has_face_indices,
            },
            minimum,
        ))
    }

    pub(super) fn get(self, section: &[u8], id: u32) -> Option<AssetDescriptor> {
        if id >= self.asset_count {
            return None;
        }
        let offset = (id as usize).checked_mul(ASSET_WIDTH)?.checked_add(16)?;
        AssetDescriptor::decode(SafeBytes::new(section).slice(offset, ASSET_WIDTH)?)
    }
}

fn relative_asset_path(path: &str) -> bool {
    !path.contains(['\\', '\0']) && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

#[derive(Default)]
pub(super) struct CalcPool {
    flags: Vec<u8>,
}

impl CalcPool {
    pub(super) fn decode(
        section: Option<(&[u8], u32)>,
        role: BundleRole,
    ) -> Result<Self, LoadError> {
        let Some((mut remaining, count)) = section else {
            return Ok(Self::default());
        };
        let header = SafeBytes::new(take(&mut remaining, 1, 16).ok_or(INVALID)?);
        let clamps = header.u32_le(0).ok_or(INVALID)?;
        let calcs = header.u32_le(4).ok_or(INVALID)?;
        if !header.is_all_zero(8, 16) || clamps.checked_add(calcs) != Some(count) {
            return Err(INVALID);
        }
        if clamps > CALC_POOL_INDEX_MASK + 1 || calcs > CALC_POOL_INDEX_MASK + 1 {
            return Err(CAPACITY);
        }
        let operands = take(&mut remaining, clamps as usize, 24).ok_or(INVALID)?;
        if calcs as usize > remaining.len() / 4 {
            return Err(INVALID);
        }
        let mut pool = Self::default();
        pool.flags
            .try_reserve_exact(calcs as usize)
            .map_err(|_| CAPACITY)?;
        for _ in 0..calcs {
            let [terms, percent, viewport, reserved] = take(&mut remaining, 1, 4).ok_or(INVALID)?
            else {
                return Err(INVALID);
            };
            if *terms > 8 || *reserved != 0 {
                return Err(INVALID);
            }
            let mut previous = 0;
            let mut has_percent = false;
            let mut has_viewport = false;
            for term in take(&mut remaining, usize::from(*terms), 8)
                .ok_or(INVALID)?
                .as_chunks::<8>()
                .0
            {
                let term = SafeBytes::new(term);
                let unit = term.u32_le(0).ok_or(INVALID)?;
                if unit <= previous
                    || !matches!(
                        unit,
                        LEN_TAG_PX | LEN_TAG_DP | LEN_TAG_REM | PERCENT | LEN_TAG_VW..=LEN_TAG_VMAX
                    )
                {
                    return Err(INVALID);
                }
                verify_literal_length(unit, term.u32_le(4).ok_or(INVALID)?, false, role)?;
                previous = unit;
                has_percent |= unit == PERCENT;
                has_viewport |= (LEN_TAG_VW..=LEN_TAG_VMAX).contains(&unit);
            }
            if *percent != u8::from(has_percent) || *viewport != u8::from(has_viewport) {
                return Err(INVALID);
            }
            pool.flags.push(*percent | (*viewport << 1));
        }
        if !remaining.is_empty() {
            return Err(INVALID);
        }
        for operand in operands.as_chunks::<8>().0 {
            let operand = SafeBytes::new(operand);
            let bits = operand.u32_le(0).ok_or(INVALID)?;
            match operand.u32_le(4).ok_or(INVALID)? {
                TOKEN_LENGTH if valid_token_address(bits) => {}
                TOKEN_LENGTH => return Err(TOKEN_ABI),
                LEN_TAG_STATIC_CALC if bits < calcs => {}
                tag => verify_literal_length(tag, bits, true, role)?,
            }
        }
        Ok(pool)
    }

    pub(super) fn flags(&self, id: u32) -> Option<(bool, bool)> {
        self.flags
            .get(id as usize)
            .map(|&flags| (flags & 1 != 0, flags & 2 != 0))
    }
}

fn valid_token_address(address: u32) -> bool {
    (2..=255).contains(&(address >> 16))
}

#[test]
fn reserved_ink_watermarks_fail_before_reading_the_table() {
    for count in [0x3fff_ff00_u32, 0x3fff_ffff, u32::MAX] {
        let mut header = [0; 16];
        header[..4].copy_from_slice(&count.to_le_bytes());
        assert_eq!(
            verify_ink(
                Some((&header, count)),
                None,
                AssetPool::default(),
                BundleRole::App,
                &MountProfile::default()
            ),
            Err(CAPACITY)
        );
    }
}

pub(super) fn verify_ink(
    section: Option<(&[u8], u32)>,
    raw_assets: Option<&[u8]>,
    assets: AssetPool,
    role: BundleRole,
    profile: &MountProfile,
) -> Result<bool, LoadError> {
    let Some((mut remaining, count)) = section else {
        return Ok(false);
    };
    let header = SafeBytes::new(take(&mut remaining, 1, 16).ok_or(INVALID)?);
    let inks = header.u32_le(0).ok_or(INVALID)?;
    let gradients = header.u32_le(4).ok_or(INVALID)?;
    let images = header.u32_le(8).ok_or(INVALID)?;
    if inks
        .checked_add(gradients)
        .and_then(|n| n.checked_add(images))
        != Some(count)
        || header.u32_le(12) != Some(0)
    {
        return Err(INVALID);
    }
    if inks >= fret_loader::INK_SENTINEL_PREFIX || gradients > 1 << 29 {
        return Err(CAPACITY);
    }
    let rgba_table = take(&mut remaining, inks as usize, 16).ok_or(INVALID)?;
    let gradient_table =
        take(&mut remaining, gradients as usize, GRADIENT_TEMPLATE_LEN).ok_or(INVALID)?;
    let image_table =
        take(&mut remaining, images as usize, BG_IMAGE_TEMPLATE_LEN).ok_or(INVALID)?;
    if !remaining.is_empty() {
        return Err(INVALID);
    }
    let mut hdr = false;
    for rgba in rgba_table.as_chunks::<16>().0 {
        let rgba = SafeBytes::new(rgba);
        hdr |= verify_rgba(
            [
                rgba.f32_le(0).ok_or(INVALID)?,
                rgba.f32_le(4).ok_or(INVALID)?,
                rgba.f32_le(8).ok_or(INVALID)?,
                rgba.f32_le(12).ok_or(INVALID)?,
            ],
            role,
            profile,
        )?;
    }
    // The mount resolves these bundle-local addresses against its verified token schemas.
    let reloc = PoolRelocationBase::default();
    let local_token = |schema, slot| Some((schema, slot));
    for gradient in gradient_table.as_chunks::<GRADIENT_TEMPLATE_LEN>().0 {
        GradientTemplateDesc::decode_verify_and_relocate(gradient, inks, &reloc, local_token)?;
    }
    for image in image_table.as_chunks::<BG_IMAGE_TEMPLATE_LEN>().0 {
        let desc = BgImageTemplateDesc::decode_verify_and_relocate(
            image,
            assets.asset_count,
            inks,
            &reloc,
            local_token,
        )?;
        if raw_assets
            .and_then(|raw| assets.get(raw, desc.asset_id()))
            .is_none_or(|asset| asset.kind != 2)
        {
            return Err(INVALID);
        }
    }
    Ok(hdr)
}

pub(super) fn verify_metrics(
    section: Option<(&[u8], u32)>,
    calcs: &CalcPool,
    fonts: u32,
    locales: usize,
    role: BundleRole,
) -> Result<(), LoadError> {
    let Some((mut remaining, count)) = section else {
        return Ok(());
    };
    let header = SafeBytes::new(
        take(&mut remaining, 1, fret_loader::TEXT_METRICS_HEADER_LEN).ok_or(INVALID)?,
    );
    if header.u32_le(0) != Some(count)
        || !header.is_all_zero(4, fret_loader::TEXT_METRICS_HEADER_LEN)
    {
        return Err(INVALID);
    }
    let records = take(
        &mut remaining,
        count as usize,
        fret_loader::TEXT_METRIC_RECORD_LEN,
    )
    .ok_or(INVALID)?;
    if !remaining.is_empty() {
        return Err(INVALID);
    }
    for record in records
        .as_chunks::<{ fret_loader::TEXT_METRIC_RECORD_LEN }>()
        .0
    {
        let literals = metric_literals(record)?;
        TextStyleTokenSlots::decode_verify_and_relocate(
            literals,
            fonts,
            calcs.flags.len() as u32,
            &PoolRelocationBase::default(),
            role,
            |id| (usize::from(id) < locales).then_some(id),
            |id| calcs.flags(id),
        )?;
    }
    Ok(())
}

fn metric_literals(bytes: &[u8]) -> Result<[[u32; 4]; 4], LoadError> {
    use fret_loader::{
        METRIC_INHERIT, METRIC_LITERAL, METRIC_STYLE_FIELD, METRIC_TOKEN, TEXT_METRIC_COLUMN_LEN,
        TEXT_METRIC_COLUMNS,
    };
    let mut fields = [(0u32, 0u32); TEXT_METRIC_COLUMNS];
    let mut present = 0;
    for (index, (raw, field)) in bytes
        .as_chunks::<TEXT_METRIC_COLUMN_LEN>()
        .0
        .iter()
        .zip(&mut fields)
        .enumerate()
    {
        let raw = SafeBytes::new(raw);
        let provenance = raw.u8_at(0).ok_or(INVALID)?;
        let detail = raw.u8_at(1).ok_or(INVALID)?;
        let bits = raw.u32_le(4).ok_or(INVALID)?;
        let member = match index {
            4 => None,
            0..=3 => Some(index),
            _ => Some(index - 1),
        };
        if raw.u16_le(2) != Some(0) {
            return Err(INVALID);
        }
        match provenance {
            METRIC_INHERIT if detail == 0 && bits == 0 => {}
            METRIC_LITERAL => {
                if !matches!(index, 1 | 3 | 7) && detail != 0 {
                    return Err(INVALID);
                }
                match index {
                    2 | 8 if bits > u32::from(u16::MAX) => return Err(BOUNDS),
                    4 if bits > 5 => return Err(BOUNDS),
                    5 | 6 | 9 if bits > 1 => return Err(BOUNDS),
                    _ => {}
                }
                if let Some(member) = member {
                    present |= 1 << member;
                }
                *field = (u32::from(detail), bits);
            }
            METRIC_TOKEN if detail == 0 && valid_token_address(bits) => {}
            METRIC_STYLE_FIELD
                if member == Some(usize::from(detail)) && valid_token_address(bits) => {}
            METRIC_TOKEN | METRIC_STYLE_FIELD => return Err(TOKEN_ABI),
            _ => return Err(INVALID),
        }
    }
    let [
        (_, family),
        (size_unit, size),
        (_, weight),
        (height_unit, height),
        _,
        (_, style),
        (_, numeric),
        (spacing_unit, spacing),
        (_, lang),
        (_, wrap),
    ] = fields;
    Ok([
        [
            present,
            family,
            weight | (lang << 16),
            style | (numeric << 8) | (wrap << 16),
        ],
        [size_unit, size, height, height_unit],
        [spacing_unit, spacing, 0, 0],
        [0; 4],
    ])
}
