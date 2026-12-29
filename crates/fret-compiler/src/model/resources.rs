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
    pub(crate) assets: Vec<u32>,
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
    let number = numeric
        .filter(|_| matches!(value.ty, TY_NUMBER_ID | TY_RATIO_SCALE_ID | TY_ANGLE_ID))
        .map(f64::from_bits);
    let bound = |value: &Expr, min: f32, max: f32| {
        literal_length(value).is_some_and(|(tag, val)| {
            !matches!(tag, LEN_TAG_DP | LEN_TAG_PX) || !(min..=max).contains(&val)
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
        "line_height" => number.is_some_and(|n| !(0.8..=3.0).contains(&n)),
        "letter_spacing" => length.is_some_and(|(tag, v)| match tag {
            LEN_TAG_DP | LEN_TAG_PX => v.abs() > 8.0,
            LEN_TAG_REM => !(-0.1..=0.5).contains(&v),
            _ => true,
        }),
        "scale" | "scale_x" | "scale_y" => number.is_some_and(|n| !(0.5..=1.5).contains(&n)),
        "rotate" => number.is_some_and(|r| r.to_degrees().abs() > 15.0),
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
        "transform" => ["x", "y"]
            .into_iter()
            .any(|key| field_bound(key, -16.0, 16.0)),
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
        "ttf" | "otf" => 4,
        "cur" => 5,
        _ => return None,
    })
}

fn image_extension(ext: &str) -> bool {
    matches!(ext, "png" | "ktx2" | "webp" | "jpg" | "jpeg")
}

pub(crate) fn asset_size(path: &str, kind: u8, bytes: &[u8], max_dimension: u32) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    let ext = path.rsplit_once('.').map(|(_, e)| e).unwrap_or_default();
    if kind == 4 {
        font_metrics(bytes)?;
        return u32::try_from(bytes.len()).ok();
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
        (SafeBytes(bytes).u32_le(20)?, SafeBytes(bytes).u32_le(24)?)
    } else if ext == "svg" && std::str::from_utf8(bytes).ok()?.contains("<svg") {
        // Vector resources have no predecoded texture. Rasterization is host-owned.
        return Some(0);
    } else if ext == "cur" {
        cur_extent(SafeBytes(bytes))?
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
        let r = SafeBytes(bytes);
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

pub(crate) fn font_metrics(bytes: &[u8]) -> Option<[f32; 4]> {
    if !matches!(bytes.get(..4)?, b"\0\x01\0\0" | b"OTTO" | b"true") {
        return None;
    }
    let count = usize::from(big_u16(bytes, 4)?);
    let table = |tag: &[u8; 4]| {
        for i in 0..count {
            let off = 12 + i * 16;
            if bytes.get(off..off + 4)? == tag {
                return SafeBytes(bytes).slice(
                    big_u32(bytes, off + 8)? as usize,
                    big_u32(bytes, off + 12)? as usize,
                );
            }
        }
        None
    };
    let units = f32::from(big_u16(table(b"head")?, 18)?);
    if !((16.0..=16384.0).contains(&units)) {
        return None;
    }
    let hhea = table(b"hhea")?;
    Some([
        f32::from(big_u16(hhea, 4)? as i16) / units,
        -f32::from(big_u16(hhea, 6)? as i16) / units,
        f32::from(big_u16(hhea, 8)? as i16) / units,
        units,
    ])
}
