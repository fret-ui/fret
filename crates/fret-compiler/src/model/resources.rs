//! Resources, bounded asset metadata, and Mod property budgets.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub(crate) mod atlas;

use std::collections::BTreeSet;

use super::{
    expr::{constant, length_bits, length_parts, scalar},
    i18n::MessageGroup,
    types::Types,
};
use crate::{
    PackageFs, blake3_64,
    emit::dag::{Expr, ExprKind},
};
use fret_loader::*;

#[derive(Debug)]
pub(crate) struct Asset {
    pub(crate) kind: u8,
    pub(crate) digest: [u8; 16],
    pub(crate) path: String,
    pub(crate) data: AssetData,
    pub(crate) decoded_bytes: u32,
}

#[derive(Debug)]
pub(crate) enum AssetData {
    Encoded(Vec<u8>),
    AtlasReference { byte_len: u32 },
}

#[derive(Debug)]
pub(crate) struct Font {
    pub(crate) family: String,
    pub(crate) faces: Vec<(u32, u32)>,
    pub(crate) fallbacks: Vec<String>,
    pub(crate) metrics: [f32; 4],
}

#[derive(Default, Debug)]
pub(crate) struct Resources {
    pub(crate) assets: Vec<Asset>,
    pub(crate) fonts: Vec<Font>,
    pub(crate) locales: BTreeSet<String>,
    pub(crate) messages: Vec<MessageGroup>,
}

impl Resources {
    pub(crate) fn atlas_bytes(&self) -> Option<(u32, u32)> {
        self.assets
            .iter()
            .try_fold((0u32, 0u32), |(font, texture), asset| {
                if asset.kind == 4 {
                    Some((font.checked_add(asset.decoded_bytes)?, texture))
                } else {
                    Some((font, texture.checked_add(asset.decoded_bytes)?))
                }
            })
    }
}

pub(crate) fn mod_composite_property(name: &str) -> bool {
    matches!(
        name,
        "backdrop_blur"
            | "filter_blur"
            | "drop_shadow"
            | "box_shadow"
            | "isolation"
            | "blend_mode"
            | "mask"
    )
}

impl Types {
    /// Shadow lowering produces canonical records, lists, nulls and conditional
    /// alternatives. Sum simultaneous layers and take the peak across alternatives.
    fn mod_shadow_cost(&self, profile: &MountProfile, value: &Expr) -> Option<(u16, f32)> {
        let mut costs = std::collections::HashMap::<_, Option<(u16, f32)>>::new();
        for node in value.postorder() {
            let cost = |v: &Expr| costs.get(&v.id()).copied().flatten();
            let result = match &node.kind {
                ExprKind::Branch { yes, no, .. } => cost(yes)
                    .zip(cost(no))
                    .map(|((a, x), (b, y))| (a.max(b), x.max(y))),
                _ if self.list_elem(node.ty).is_none() => {
                    mod_property_cost(self, profile, "box_shadow", node)
                }
                ExprKind::Composite { slots } => {
                    slots
                        .iter()
                        .try_fold((0u16, 0f32), |(count, peak), (_, layer)| {
                            let (n, r) = cost(layer)?;
                            Some((count.checked_add(n)?, peak.max(r)))
                        })
                }
                _ => None,
            };
            costs.insert(node.id(), result);
        }
        costs.remove(&value.id()).flatten()
    }

    pub(crate) fn mod_shadow_list(
        &mut self,
        profile: &MountProfile,
        layers: Expr,
    ) -> Option<(Expr, u16)> {
        let (count, peak) = self.mod_shadow_cost(profile, &layers)?;
        // The v1 admission reader charges one layer for a positive top-level
        // blur slot. Reserve only the remaining layers at projection time.
        let blur = constant(TY_LENGTH_ID, length_bits(LEN_TAG_DP, peak));
        let ty = self
            .anonymous(
                NominalTypeKind::Struct,
                vec![("blur".into(), blur.ty), ("layers".into(), layers.ty)],
            )
            .ok()?;
        let record = Expr::new(
            ty,
            ExprKind::Composite {
                slots: vec![(0, blur), (1, layers)],
            },
        );
        Some((record, count.saturating_sub(1)))
    }
}

pub(crate) fn mod_property_cost(
    types: &Types,
    profile: &MountProfile,
    name: &str,
    value: &Expr,
) -> Option<(u16, f32)> {
    let numeric = scalar(value);
    let length = literal_length(value);
    let scalar_number = |value: &Expr| {
        scalar(value)
            .filter(|_| matches!(value.ty, TY_NUMBER_ID | TY_RATIO_SCALE_ID | TY_ANGLE_ID))
            .map(f64::from_bits)
    };
    let number = scalar_number(value);
    let bound = |value: &Expr, min: f32, max: f32| {
        literal_length(value).is_some_and(|(tag, val)| {
            !matches!(tag, LEN_TAG_DP | LEN_TAG_PX) || !(min..=max).contains(&val)
        })
    };
    let scale_invalid =
        |value: &Expr| scalar_number(value).is_some_and(|n| !(0.5..=1.5).contains(&n));
    let angle_invalid = |value: &Expr| {
        scalar_number(value).is_some_and(|r| !r.is_finite() || r.to_degrees().abs() > 15.0)
    };
    let perspective_invalid = |value: &Expr| {
        literal_length(value).is_some_and(|(tag, val)| {
            !matches!(tag, LEN_TAG_DP | LEN_TAG_PX)
                || !val.is_finite()
                || (val > 0.0 && val < 100.0)
        })
    };
    let member = |name: &str| {
        let ExprKind::Composite { slots } = &value.kind else {
            return None;
        };
        let (id, _) = types.field(value.ty, name)?;
        slots
            .iter()
            .find(|(slot, _)| *slot == id)
            .map(|(_, expr)| expr)
    };
    let field_bound = |name, min, max| member(name).is_some_and(|v| bound(v, min, max));
    let invalid = match name {
        "font_size" => length.is_some_and(|(tag, v)| match tag {
            LEN_TAG_DP | LEN_TAG_PX => !(8.0..=64.0).contains(&v),
            LEN_TAG_REM => !(0.5..=4.0).contains(&v),
            _ => true,
        }),
        "line_height" => {
            number.is_some_and(|n| !(0.8..=3.0).contains(&n))
                || value.ty == TY_LENGTH_ID
                    && crate::emit::pools::calc_terms(value).is_some_and(|terms| {
                        fret_loader::mod_line_height_pixels(
                            terms
                                .into_iter()
                                .map(|(unit, bits)| (unit, f32::from_bits(bits))),
                        )
                        .is_none()
                    })
        }
        "letter_spacing" => length.is_some_and(|(tag, v)| match tag {
            LEN_TAG_DP | LEN_TAG_PX => v.abs() > 8.0,
            LEN_TAG_REM => !(-0.1..=0.5).contains(&v),
            _ => true,
        }),
        "text_decoration_thickness" => length.is_some_and(|(tag, v)| match tag {
            LEN_TAG_DP | LEN_TAG_PX => !(0.0..=8.0).contains(&v),
            LEN_TAG_REM => !(0.0..=0.5).contains(&v),
            _ => true,
        }),
        "text_underline_offset" => length.is_some_and(|(tag, v)| match tag {
            LEN_TAG_DP | LEN_TAG_PX => v.abs() > 16.0,
            LEN_TAG_REM => v.abs() > 1.0,
            _ => true,
        }),
        "scale" | "scale_x" | "scale_y" => scale_invalid(value),
        "rotate" | "rotate_x" | "rotate_y" | "skew_x" | "skew_y" => angle_invalid(value),
        "perspective" => perspective_invalid(value),
        "backdrop_blur" | "filter_blur" => {
            bound(value, 0.0, profile.max_mod_blur_radius_dp.min(64.0))
        }
        "drop_shadow" => {
            field_bound("blur", 0.0, profile.max_mod_blur_radius_dp.min(64.0))
                || ["x", "y"]
                    .into_iter()
                    .any(|key| field_bound(key, -32.0, 32.0))
        }
        "cursor" => numeric == Some(crate::blake3_64(b"none")),
        "outline" => field_bound("width", 0.0, 8.0) || field_bound("offset", -8.0, 8.0),
        "box_shadow" => {
            value.ty != TY_NULL_LITERAL && member("blur").is_none()
                || field_bound("blur", 0.0, 64.0)
                || ["offset_x", "offset_y", "spread"]
                    .into_iter()
                    .any(|key| field_bound(key, -32.0, 32.0))
        }
        "text_outline" => field_bound("width", 0.0, 4.0),
        "text_shadow" => {
            field_bound("blur", 0.0, 4.0)
                || ["x", "y", "offset_x", "offset_y"]
                    .into_iter()
                    .any(|key| field_bound(key, -8.0, 8.0))
        }
        "transform" => {
            ["x", "y"]
                .into_iter()
                .any(|key| field_bound(key, -16.0, 16.0))
                || ["scale", "scale_x", "scale_y"]
                    .into_iter()
                    .any(|key| member(key).is_some_and(scale_invalid))
                || ["rotate", "rotate_x", "rotate_y", "skew_x", "skew_y"]
                    .into_iter()
                    .any(|key| member(key).is_some_and(angle_invalid))
                || member("perspective").is_some_and(perspective_invalid)
        }
        "x" | "y" => bound(value, -16.0, 16.0),
        _ => false,
    };
    if invalid {
        return None;
    }
    let max_blur = |field: Option<&Expr>, limit: f32| {
        field
            .and_then(literal_length)
            .map_or(limit, |(_, radius)| radius)
    };
    let (mut offscreen, mut radius) = (false, 0.0);
    match name {
        "backdrop_blur" | "filter_blur" => {
            radius = max_blur(Some(value), profile.max_mod_blur_radius_dp.min(64.0));
            offscreen = radius > 0.0;
        }
        "box_shadow" if value.ty != TY_NULL_LITERAL => {
            radius = member("blur").map_or(0.0, |v| max_blur(Some(v), 64.0));
            offscreen = radius > 0.0;
        }
        "isolation" => offscreen = numeric.is_none_or(|tag| tag != blake3_64(b"auto")),
        "blend_mode" => offscreen = numeric.is_none_or(|tag| tag != blake3_64(b"src_over")),
        "mask" => offscreen = numeric.is_none_or(|tag| tag != blake3_64(b"none")),
        "drop_shadow" if value.ty != TY_NULL_LITERAL => {
            radius = max_blur(member("blur"), profile.max_mod_blur_radius_dp.min(64.0));
            offscreen = true;
        }
        _ => {}
    }
    Some((u16::from(offscreen), radius))
}

fn literal_length(value: &Expr) -> Option<(u32, f32)> {
    (value.ty == TY_LENGTH_ID)
        .then(|| scalar(value))
        .flatten()
        .map(|bits| {
            let (tag, raw) = length_parts(bits);
            (tag, f32::from_bits(raw))
        })
}

pub(crate) fn join_path(base: &str, path: &str) -> String {
    if base.is_empty() {
        path.to_owned()
    } else {
        format!("{}/{path}", base.trim_end_matches('/'))
    }
}

#[derive(Debug, Default)]
pub(crate) struct AssetFiles {
    pub(crate) included: BTreeSet<String>,
    descriptors: BTreeSet<String>,
}

impl AssetFiles {
    pub(crate) fn collect(fs: &dyn PackageFs, root: &str, patterns: &[String]) -> Self {
        let mut files = Self::default();
        let mut dirs = vec![(String::new(), 0)];
        while let Some((dir, depth)) = dirs.pop() {
            if depth > 64 {
                continue;
            }
            if let Some(entries) = fs.list_dir(&join_path(root, &dir)) {
                for entry in entries
                    .into_iter()
                    .filter(|n| !n.contains(['/', '\\']) && !n.starts_with('.'))
                {
                    let path = join_path(&dir, &entry);
                    let full = join_path(root, &path);
                    if fs.is_symlink_escape(&full) {
                        continue;
                    }
                    // Virtual providers may return an empty listing for a leaf file.
                    if fs
                        .list_dir(&full)
                        .is_some_and(|children| !children.is_empty())
                    {
                        dirs.push((path, depth + 1));
                    } else if path.ends_with(".atlas.json") {
                        files.descriptors.insert(path);
                    } else if patterns.iter().any(|glob| glob_matches(glob, &path)) {
                        files.included.insert(path);
                    }
                }
            }
        }
        files
    }

    pub(crate) fn resolve(&self, includes: &[String], path: &str) -> Option<String> {
        let atlas = atlas::sub_uri(path);
        if let Some(file) = self.included.get(path).or_else(|| {
            self.included.iter().find(|file| {
                let name = file.strip_prefix("assets/").unwrap_or(file);
                name == path
                    || name.rsplit_once('.').is_some_and(|(stem, ext)| {
                        stem == path
                            && !ext.contains('/')
                            && (atlas.is_none() || image_extension(ext))
                    })
            })
        }) {
            return Some(file.clone());
        }

        // A native descriptor indexes complete sprite keys, including any dots in the key.
        let (descriptor, sprite) = atlas?;
        let under_assets = join_path("assets", descriptor);
        [descriptor, &under_assets]
            .into_iter()
            .find_map(|descriptor| {
                let file = join_path(descriptor, sprite);
                (self.descriptors.contains(descriptor)
                    && includes.iter().any(|glob| asset_glob_matches(glob, &file)))
                .then_some(file)
            })
    }
}

pub(crate) fn asset_glob_matches(glob: &str, path: &str) -> bool {
    glob_matches(glob, path)
        || atlas::sub_uri(path).is_some_and(|(descriptor, _)| glob_matches(glob, descriptor))
}

fn glob_matches(glob: &str, path: &str) -> bool {
    let pattern: Vec<_> = glob.split('/').collect();
    let segments: Vec<_> = path.split('/').collect();
    let mut matched = vec![false; segments.len() + 1];
    if let Some(first) = matched.first_mut() {
        *first = true;
    }
    for part in pattern {
        if part == "**" {
            let mut found = false;
            for m in &mut matched {
                found |= *m;
                *m = found;
            }
        } else {
            let old = matched.clone();
            for (slot, (matched, segment)) in
                matched.iter_mut().skip(1).zip(old.iter().zip(&segments))
            {
                *slot = *matched && segment_glob(part.as_bytes(), segment.as_bytes());
            }
            if let Some(first) = matched.first_mut() {
                *first = false;
            }
        }
    }
    matched.last() == Some(&true)
}

fn segment_glob(mut pattern: &[u8], mut candidate: &[u8]) -> bool {
    let mut star = None;
    while let Some((&ch, tail)) = candidate.split_first() {
        match pattern.split_first() {
            Some((b'*', rest)) => {
                pattern = rest;
                star = Some((rest, candidate));
            }
            Some((&p, rest)) if p == ch || p == b'?' => {
                pattern = rest;
                candidate = tail;
            }
            _ => {
                if let Some((restart, input)) = star
                    && let Some((_, next)) = input.split_first()
                {
                    star = Some((restart, next));
                    pattern = restart;
                    candidate = next;
                } else {
                    return false;
                }
            }
        }
    }
    pattern.iter().all(|&byte| byte == b'*')
}

pub(crate) fn asset_kind(path: &str) -> Option<u8> {
    if atlas::sub_uri(path).is_some() {
        return Some(2);
    }
    let ext = path.rsplit_once('.')?.1;
    Some(match ext {
        "svg" => 1,
        ext if image_extension(ext) => 2,
        "wav" | "ogg" | "opus" => 3,
        ext if font_extension(ext) => 4,
        "cur" => 5,
        _ => return None,
    })
}

fn font_extension(ext: &str) -> bool {
    ext.eq_ignore_ascii_case("ttf")
        || ext.eq_ignore_ascii_case("otf")
        || ext.eq_ignore_ascii_case("ttc")
        || ext.eq_ignore_ascii_case("otc")
}

fn image_extension(ext: &str) -> bool {
    matches!(ext, "png" | "ktx2" | "webp" | "jpg" | "jpeg")
}

pub(crate) fn font_asset_size_at(bytes: &[u8], face_index: u32) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    font_metrics_at(bytes, face_index)?;
    u32::try_from(bytes.len()).ok()
}

pub(crate) fn asset_size(path: &str, kind: u8, bytes: &[u8], max_dimension: u32) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    let ext = path.rsplit_once('.').map(|(_, e)| e).unwrap_or_default();
    if kind == 4 {
        return font_asset_size_at(bytes, 0);
    }
    if kind == 3 {
        if (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(&b"WAVE"[..]))
            || bytes.starts_with(b"OggS")
        {
            return Some(0);
        }
        return None;
    }
    let extent = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.get(12..16) == Some(b"IHDR") {
        (big_u32(bytes, 16)?, big_u32(bytes, 20)?)
    } else if bytes.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n") {
        (
            SafeBytes::new(bytes).u32_le(20)?,
            SafeBytes::new(bytes).u32_le(24)?,
        )
    } else if ext == "svg" && std::str::from_utf8(bytes).ok()?.contains("<svg") {
        // Vector resources have no predecoded texture. Rasterization is host-owned.
        return Some(0);
    } else if ext == "cur" {
        cur_extent(SafeBytes::new(bytes))?
    } else if matches!(ext, "webp" | "jpg" | "jpeg") || atlas::sub_uri(path).is_some() {
        image_extent(bytes)?
    } else {
        return None;
    };
    rgba_bytes(extent, max_dimension)
}

pub(crate) fn rgba_bytes((w, h): (u32, u32), max_dimension: u32) -> Option<u32> {
    if w == 0 || h == 0 || w > max_dimension || h > max_dimension {
        return None;
    }
    w.checked_mul(h)?.checked_mul(4)
}

fn image_extent(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        let r = SafeBytes::new(bytes);
        return match r.slice(12, 4)? {
            b"VP8X" => Some(((r.u32_le(24)? & 0xff_ffff) + 1, (r.u32_le(26)? >> 8) + 1)),
            b"VP8 " => {
                if (r.u8_at(20)? & 1) != 0 || r.slice(23, 3)? != [0x9d, 0x01, 0x2a] {
                    return None;
                }
                Some((
                    u32::from(r.u16_le(26)? & 0x3fff),
                    u32::from(r.u16_le(28)? & 0x3fff),
                ))
            }
            b"VP8L" => {
                if r.u8_at(20)? != 0x2f {
                    return None;
                }
                let bits = r.u32_le(21)?;
                Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
            }
            _ => None,
        };
    }
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut offset = 2usize;
    while let Some(marker) = bytes.get(offset..offset.checked_add(2)?) {
        let [0xff, kind] = marker else {
            return None;
        };
        let length = usize::from(big_u16(bytes, offset + 2)?);
        if matches!(*kind, 0xc0..=0xc3) {
            return Some((
                u32::from(big_u16(bytes, offset + 7)?),
                u32::from(big_u16(bytes, offset + 5)?),
            ));
        }
        if length < 2 || *kind == 0xda {
            return None;
        }
        offset = offset.checked_add(length + 2)?;
    }
    None
}

fn cur_extent(raw: SafeBytes<'_>) -> Option<(u32, u32)> {
    if raw.slice(0, 4)? != [0x00, 0x00, 0x02, 0x00] {
        return None;
    }
    let count = usize::from(raw.u16_le(4)?);
    if count == 0 {
        return None;
    }
    let mut max_w = 0u32;
    let mut max_h = 0u32;
    for i in 0..count {
        let entry = 6usize.checked_add(i.checked_mul(16)?)?;
        let w = match raw.u8_at(entry)? {
            0 => 256,
            n => u32::from(n),
        };
        let h = match raw.u8_at(entry + 1)? {
            0 => 256,
            n => u32::from(n),
        };
        let size = usize::try_from(raw.u32_le(entry + 8)?).ok()?;
        let offset = usize::try_from(raw.u32_le(entry + 12)?).ok()?;
        raw.slice(offset, size)?;
        max_w = max_w.max(w);
        max_h = max_h.max(h);
    }
    Some((max_w, max_h))
}

fn big_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn big_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn big_i16(bytes: &[u8], offset: usize) -> Option<i16> {
    Some(big_u16(bytes, offset)? as i16)
}

const TTC_VERSION_1: u32 = 0x0001_0000;
const TTC_VERSION_2: u32 = 0x0002_0000;
const MAX_SFNT_TABLES: usize = 256;
const SFNT_HEADER_LEN: usize = 12;
const SFNT_TABLE_RECORD_LEN: usize = 16;
const SFNT_HEAD_MIN_LEN: usize = 54;
const SFNT_HHEA_MIN_LEN: usize = 36;
const SFNT_OS2_MIN_LEN: usize = 78;
const OS2_USE_TYPO_METRICS: u16 = 1 << 7;
const TTC_MIN_OUTPUT_CAP: usize = 64 * 1024;
const TTC_HARD_OUTPUT_CAP: usize = 128 * 1024 * 1024;

/// Validates a standalone `.ttf`/`.otf` or `.ttc`/`.otc` face at `face_index` with zero heap
/// allocation using the exact same SFNT/TTC structural, DSIG v2, duplicate-tag, bounds, and
/// amplification-cap rules as `fret_render::extract_ttc_face`, then extracts normalized horizontal
/// metrics `[ascender / units, -descender / units, line_gap / units, units]` matching `skrifa`.
pub(crate) fn font_metrics_at(bytes: &[u8], face_index: u32) -> Option<[f32; 4]> {
    let sfnt_offset = if bytes.starts_with(b"ttcf") {
        let version = big_u32(bytes, 4)?;
        if version != TTC_VERSION_1 && version != TTC_VERSION_2 {
            return None;
        }
        let num_fonts = big_u32(bytes, 8)?;
        if num_fonts == 0 || num_fonts > MAX_TTC_FONTS || face_index >= num_fonts {
            return None;
        }
        let offsets_end =
            SFNT_HEADER_LEN.checked_add(usize::try_from(num_fonts).ok()?.checked_mul(4)?)?;
        let header_end = if version == TTC_VERSION_2 {
            let end = offsets_end.checked_add(12)?;
            if end > bytes.len() {
                return None;
            }
            let dsig_tag = bytes.get(offsets_end..offsets_end.checked_add(4)?)?;
            let dsig_len = big_u32(bytes, offsets_end.checked_add(4)?)?;
            let dsig_off = big_u32(bytes, offsets_end.checked_add(8)?)?;
            if dsig_tag == [0, 0, 0, 0] {
                if dsig_len != 0 || dsig_off != 0 {
                    return None;
                }
            } else if dsig_tag == b"DSIG" {
                let dsig_start = usize::try_from(dsig_off).ok()?;
                let dsig_size = usize::try_from(dsig_len).ok()?;
                let dsig_end = dsig_start.checked_add(dsig_size)?;
                if dsig_end > bytes.len() || (dsig_size > 0 && dsig_start < end) {
                    return None;
                }
            } else {
                return None;
            }
            end
        } else {
            if offsets_end > bytes.len() {
                return None;
            }
            offsets_end
        };
        let entry =
            SFNT_HEADER_LEN.checked_add(usize::try_from(face_index).ok()?.checked_mul(4)?)?;
        let dir_offset = usize::try_from(big_u32(bytes, entry)?).ok()?;
        if dir_offset < header_end {
            return None;
        }
        dir_offset
    } else {
        if face_index != 0 {
            return None;
        }
        0
    };

    let sfnt_magic = bytes.get(sfnt_offset..sfnt_offset.checked_add(4)?)?;
    if !matches!(sfnt_magic, b"\0\x01\0\0" | b"OTTO" | b"true") {
        return None;
    }
    let count = usize::from(big_u16(bytes, sfnt_offset.checked_add(4)?)?);
    if count == 0 || count > MAX_SFNT_TABLES {
        return None;
    }
    let records_start = sfnt_offset.checked_add(SFNT_HEADER_LEN)?;
    let records_len = count.checked_mul(SFNT_TABLE_RECORD_LEN)?;
    let records_end = records_start.checked_add(records_len)?;
    let records_bytes = bytes.get(records_start..records_end)?;

    let mut records = [([0u8; 4], 0u32, 0u32); MAX_SFNT_TABLES];
    let mut head_slice: Option<&[u8]> = None;
    let mut hhea_slice: Option<&[u8]> = None;
    let mut os2_slice: Option<&[u8]> = None;

    for (slot, raw) in records
        .iter_mut()
        .zip(records_bytes.as_chunks::<SFNT_TABLE_RECORD_LEN>().0)
    {
        let tag = [raw[0], raw[1], raw[2], raw[3]];
        let offset = u32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]);
        let length = u32::from_be_bytes([raw[12], raw[13], raw[14], raw[15]]);
        let slice = SafeBytes::new(bytes)
            .slice(usize::try_from(offset).ok()?, usize::try_from(length).ok()?)?;
        match &tag {
            b"head" => {
                if slice.len() < SFNT_HEAD_MIN_LEN {
                    return None;
                }
                head_slice = Some(slice);
            }
            b"hhea" => {
                if slice.len() < SFNT_HHEA_MIN_LEN {
                    return None;
                }
                hhea_slice = Some(slice);
            }
            b"OS/2" if slice.len() >= SFNT_OS2_MIN_LEN => {
                os2_slice = Some(slice);
            }
            _ => {}
        }
        *slot = (tag, offset, length);
    }

    let head = head_slice?;
    let hhea = hhea_slice?;

    let active = records.get_mut(..count)?;
    active.sort_unstable_by_key(|&(tag, _, _)| tag);
    if active
        .windows(2)
        .any(|pair| pair.first().map(|r| r.0) == pair.get(1).map(|r| r.0))
    {
        return None;
    }

    let max_output = bytes
        .len()
        .saturating_mul(2)
        .clamp(TTC_MIN_OUTPUT_CAP, TTC_HARD_OUTPUT_CAP);
    let mut total_len = SFNT_HEADER_LEN.checked_add(records_len)?;
    if total_len > max_output {
        return None;
    }
    for &(_, _, length) in active.iter() {
        let padded = usize::try_from(length).ok()?.checked_add(3)? & !3;
        total_len = total_len.checked_add(padded)?;
        if total_len > max_output {
            return None;
        }
    }

    let units_per_em = big_u16(head, 18)?;
    if !(16..=16384).contains(&units_per_em) {
        return None;
    }

    // Match `skrifa 0.50.0` (`Metrics::new`) default-instance line-metric resolution:
    // 1. OS/2 typographic metrics when OS/2 is present and USE_TYPO_METRICS (bit 7) is set.
    // 2. Otherwise hhea metrics.
    // 3. If hhea ascender and descender are both zero and OS/2 is present, fall back to
    //    non-zero OS/2 typo metrics, else OS/2 Windows metrics (preserving hhea line_gap).
    let mut used_typo_metrics = false;
    let (mut ascent, mut descent, mut leading) = (0.0f32, 0.0f32, 0.0f32);
    if let Some(os2) = os2_slice
        && (big_u16(os2, 62)? & OS2_USE_TYPO_METRICS) != 0
    {
        ascent = f32::from(big_i16(os2, 68)?);
        descent = f32::from(big_i16(os2, 70)?);
        leading = f32::from(big_i16(os2, 72)?);
        used_typo_metrics = true;
    }
    if !used_typo_metrics {
        ascent = f32::from(big_i16(hhea, 4)?);
        descent = f32::from(big_i16(hhea, 6)?);
        leading = f32::from(big_i16(hhea, 8)?);
        if ascent == 0.0
            && descent == 0.0
            && let Some(os2) = os2_slice
        {
            let typo_asc = big_i16(os2, 68)?;
            let typo_desc = big_i16(os2, 70)?;
            if typo_asc != 0 || typo_desc != 0 {
                ascent = f32::from(typo_asc);
                descent = f32::from(typo_desc);
                leading = f32::from(big_i16(os2, 72)?);
            } else {
                ascent = f32::from(big_u16(os2, 74)?);
                descent = -f32::from(big_u16(os2, 76)?);
            }
        }
    }

    let units = f32::from(units_per_em);
    Some([
        ascent.abs() / units,
        descent.abs() / units,
        leading / units,
        units,
    ])
}

#[cfg(test)]
mod font_metrics_tests {
    use super::*;

    fn build_sfnt(
        units: u16,
        hhea_metrics: (i16, i16, i16),
        os2: Option<(u16, i16, i16, i16, u16, u16)>,
    ) -> Vec<u8> {
        let num_tables: u16 = if os2.is_some() { 3 } else { 2 };
        let dir_end = 12 + usize::from(num_tables) * 16;
        let head_off = dir_end;
        let hhea_off = head_off + 56;
        let os2_off = hhea_off + 36;
        let total = if os2.is_some() { os2_off + 80 } else { os2_off };
        let mut buf = vec![0u8; total];
        if let Some(hdr) = buf.get_mut(..12) {
            hdr[..4].copy_from_slice(b"\0\x01\0\0");
            hdr[4..6].copy_from_slice(&num_tables.to_be_bytes());
        }
        let write_rec = |buf: &mut [u8], idx: usize, tag: &[u8; 4], off: usize, len: usize| {
            let rec_off = 12 + idx * 16;
            if let Some(rec) = buf.get_mut(rec_off..rec_off + 16) {
                rec[..4].copy_from_slice(tag);
                rec[8..12].copy_from_slice(&(off as u32).to_be_bytes());
                rec[12..16].copy_from_slice(&(len as u32).to_be_bytes());
            }
        };
        let mut idx = 0;
        if let Some((fs_sel, typo_asc, typo_desc, typo_gap, win_asc, win_desc)) = os2 {
            write_rec(&mut buf, idx, b"OS/2", os2_off, 78);
            idx += 1;
            if let Some(tbl) = buf.get_mut(os2_off..os2_off + 78) {
                tbl[62..64].copy_from_slice(&fs_sel.to_be_bytes());
                tbl[68..70].copy_from_slice(&typo_asc.to_be_bytes());
                tbl[70..72].copy_from_slice(&typo_desc.to_be_bytes());
                tbl[72..74].copy_from_slice(&typo_gap.to_be_bytes());
                tbl[74..76].copy_from_slice(&win_asc.to_be_bytes());
                tbl[76..78].copy_from_slice(&win_desc.to_be_bytes());
            }
        }
        write_rec(&mut buf, idx, b"head", head_off, 54);
        idx += 1;
        if let Some(tbl) = buf.get_mut(head_off..head_off + 54) {
            tbl[18..20].copy_from_slice(&units.to_be_bytes());
        }
        write_rec(&mut buf, idx, b"hhea", hhea_off, 36);
        if let Some(tbl) = buf.get_mut(hhea_off..hhea_off + 36) {
            tbl[4..6].copy_from_slice(&hhea_metrics.0.to_be_bytes());
            tbl[6..8].copy_from_slice(&hhea_metrics.1.to_be_bytes());
            tbl[8..10].copy_from_slice(&hhea_metrics.2.to_be_bytes());
        }
        buf
    }

    #[test]
    fn os2_use_typo_metrics_and_zero_hhea_fallbacks_match_skrifa() {
        // USE_TYPO_METRICS set (0x00C0): prefers OS/2 typo metrics over hhea.
        let use_typo = build_sfnt(
            1_000,
            (1069, -293, 0),
            Some((0x00C0, 950, -250, 40, 1100, 300)),
        );
        assert_eq!(
            font_metrics_at(&use_typo, 0),
            Some([0.95, 0.25, 0.04, 1_000.0])
        );

        // USE_TYPO_METRICS clear (0x0040): uses non-zero hhea metrics.
        let use_hhea = build_sfnt(
            1_000,
            (1069, -293, 50),
            Some((0x0040, 950, -250, 40, 1100, 300)),
        );
        assert_eq!(
            font_metrics_at(&use_hhea, 0),
            Some([1.069, 0.293, 0.05, 1_000.0])
        );

        // Zero hhea asc/desc with non-zero OS/2 typo -> falls back to OS/2 typo.
        let zero_hhea_typo =
            build_sfnt(1_000, (0, 0, 20), Some((0x0040, 900, -200, 30, 1100, 300)));
        assert_eq!(
            font_metrics_at(&zero_hhea_typo, 0),
            Some([0.9, 0.2, 0.03, 1_000.0])
        );

        // Zero hhea asc/desc and zero OS/2 typo -> falls back to OS/2 win metrics (retaining hhea gap).
        let zero_hhea_win = build_sfnt(1_000, (0, 0, 20), Some((0x0040, 0, 0, 0, 980, 220)));
        assert_eq!(
            font_metrics_at(&zero_hhea_win, 0),
            Some([0.98, 0.22, 0.02, 1_000.0])
        );

        // Positive descender stored in hhea still normalizes to positive magnitude below baseline.
        let flipped_desc = build_sfnt(1_000, (800, 200, 100), None);
        assert_eq!(
            font_metrics_at(&flipped_desc, 0),
            Some([0.8, 0.2, 0.1, 1_000.0])
        );
    }
}
