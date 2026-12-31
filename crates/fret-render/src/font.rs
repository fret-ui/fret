use std::{borrow::Cow, fmt, marker::PhantomData};

pub(crate) const EMBOLDEN_STRENGTH_EM: f32 = 1.0 / 32.0;
pub(crate) const EMBOLDEN_MITER_LIMIT: f32 = 6.0;

const TTC_MAGIC: [u8; 4] = *b"ttcf";
const DSIG_TAG: [u8; 4] = *b"DSIG";
const TTC_VERSION_1: u32 = 0x0001_0000;
const TTC_VERSION_2: u32 = 0x0002_0000;
const MAX_TTC_FONTS: u32 = 1024;
const MAX_SFNT_TABLES: u16 = 256;
const SFNT_HEADER_LEN: usize = 12;
const SFNT_TABLE_RECORD_LEN: usize = 16;
const SFNT_HEAD_MIN_LEN: usize = 54;
const SFNT_CHECKSUM_MAGIC: u32 = 0xB1B0_AFBA;
const TTC_MIN_OUTPUT_CAP: usize = 64 * 1024;
const TTC_HARD_OUTPUT_CAP: usize = 128 * 1024 * 1024;

/// Errors returned while extracting a single SFNT face from a `.ttc`/`.otc` collection or standalone font.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtcError {
    /// Input buffer is too short to contain the required header or directory.
    Truncated,
    /// Input does not begin with a recognized SFNT or OpenType Font Collection (`ttcf`) tag.
    InvalidMagic,
    /// Collection header specifies an unsupported TTC version (only `1.0` and `2.0` are supported).
    UnsupportedVersion,
    /// Collection declares zero faces or exceeds the maximum supported face count (`1024`).
    InvalidFontCount,
    /// Collection version 2.0 DSIG header descriptor is malformed or out of bounds.
    InvalidDsig,
    /// Requested `face_index` is outside the collection (or non-zero for a standalone SFNT font).
    FaceIndexOutOfRange,
    /// Selected face declares zero tables or exceeds the maximum supported table count (`256`).
    InvalidTableCount,
    /// Selected face contains duplicate 4-byte OpenType table tags.
    DuplicateTableTag,
    /// A table directory or table payload slice falls outside the input buffer bounds.
    OutOfBounds,
    /// The mandatory `head` table is missing or shorter than the OpenType minimum (54 bytes).
    InvalidHeadTable,
    /// Reassembled SFNT output would exceed the amplification or absolute size cap.
    SizeLimitExceeded,
}

impl fmt::Display for TtcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Truncated => "font data is truncated",
            Self::InvalidMagic => "unrecognized SFNT or TTC magic header",
            Self::UnsupportedVersion => "unsupported TTC header version",
            Self::InvalidFontCount => "invalid TTC face count",
            Self::InvalidDsig => "invalid TTC v2.0 DSIG descriptor",
            Self::FaceIndexOutOfRange => "requested face index is out of range",
            Self::InvalidTableCount => "invalid SFNT table count",
            Self::DuplicateTableTag => "duplicate SFNT table tag in face directory",
            Self::OutOfBounds => "SFNT table directory or payload exceeds input bounds",
            Self::InvalidHeadTable => "SFNT head table is missing or shorter than 54 bytes",
            Self::SizeLimitExceeded => "extracted SFNT exceeds output amplification limit",
        })
    }
}

impl std::error::Error for TtcError {}

fn is_valid_sfnt_version(tag: &[u8]) -> bool {
    matches!(tag, [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"true")
}

fn read_be_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_be_bytes(slice.try_into().ok()?))
}

fn read_be_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes(slice.try_into().ok()?))
}

fn sfnt_checksum(aligned_bytes: &[u8]) -> u32 {
    let (chunks, _) = aligned_bytes.as_chunks::<4>();
    chunks.iter().fold(0u32, |acc, &word| {
        acc.wrapping_add(u32::from_be_bytes(word))
    })
}

#[derive(Clone, Copy)]
struct TableRecord {
    tag: [u8; 4],
    offset: u32,
    length: u32,
}

impl TableRecord {
    const EMPTY: Self = Self {
        tag: [0; 4],
        offset: 0,
        length: 0,
    };
}

struct ValidatedSfnt {
    sfnt_version: [u8; 4],
    num_tables: u16,
    records: [TableRecord; MAX_SFNT_TABLES as usize],
    total_len: usize,
}

fn checked_sfnt_output_len(input_len: usize, records: &[TableRecord]) -> Result<usize, TtcError> {
    let records_len = records
        .len()
        .checked_mul(SFNT_TABLE_RECORD_LEN)
        .ok_or(TtcError::SizeLimitExceeded)?;
    let header_and_dir_len = SFNT_HEADER_LEN
        .checked_add(records_len)
        .ok_or(TtcError::SizeLimitExceeded)?;
    let max_output = input_len
        .saturating_mul(2)
        .clamp(TTC_MIN_OUTPUT_CAP, TTC_HARD_OUTPUT_CAP);
    let mut total_len = header_and_dir_len;
    if total_len > max_output {
        return Err(TtcError::SizeLimitExceeded);
    }
    for rec in records {
        let padded = usize::try_from(rec.length)
            .ok()
            .and_then(|len| len.checked_add(3))
            .map(|len| len & !3)
            .ok_or(TtcError::SizeLimitExceeded)?;
        total_len = total_len
            .checked_add(padded)
            .ok_or(TtcError::SizeLimitExceeded)?;
        if total_len > max_output {
            return Err(TtcError::SizeLimitExceeded);
        }
    }
    Ok(total_len)
}

fn validate_sfnt_directory(
    data: &[u8],
    table_dir_offset: usize,
) -> Result<ValidatedSfnt, TtcError> {
    let sfnt_hdr_end = table_dir_offset
        .checked_add(SFNT_HEADER_LEN)
        .ok_or(TtcError::OutOfBounds)?;
    let sfnt_hdr = data
        .get(table_dir_offset..sfnt_hdr_end)
        .ok_or(TtcError::OutOfBounds)?;
    let sfnt_version: [u8; 4] = sfnt_hdr
        .get(..4)
        .ok_or(TtcError::OutOfBounds)?
        .try_into()
        .map_err(|_| TtcError::OutOfBounds)?;
    if !is_valid_sfnt_version(&sfnt_version) {
        return Err(TtcError::InvalidMagic);
    }
    let num_tables = read_be_u16(sfnt_hdr, 4).ok_or(TtcError::OutOfBounds)?;
    if num_tables == 0 || num_tables > MAX_SFNT_TABLES {
        return Err(TtcError::InvalidTableCount);
    }

    let table_count = usize::from(num_tables);
    let records_len = table_count * SFNT_TABLE_RECORD_LEN;
    let records_end = sfnt_hdr_end
        .checked_add(records_len)
        .ok_or(TtcError::OutOfBounds)?;
    let records_bytes = data
        .get(sfnt_hdr_end..records_end)
        .ok_or(TtcError::OutOfBounds)?;

    let mut records = [TableRecord::EMPTY; MAX_SFNT_TABLES as usize];
    let mut has_head = false;
    for (slot, raw) in records
        .iter_mut()
        .zip(records_bytes.as_chunks::<SFNT_TABLE_RECORD_LEN>().0)
    {
        let tag = [raw[0], raw[1], raw[2], raw[3]];
        let offset = u32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]);
        let length = u32::from_be_bytes([raw[12], raw[13], raw[14], raw[15]]);
        let start = usize::try_from(offset).map_err(|_| TtcError::OutOfBounds)?;
        let len = usize::try_from(length).map_err(|_| TtcError::OutOfBounds)?;
        let end = start.checked_add(len).ok_or(TtcError::OutOfBounds)?;
        if end > data.len() {
            return Err(TtcError::OutOfBounds);
        }
        if tag == *b"head" {
            if len < SFNT_HEAD_MIN_LEN {
                return Err(TtcError::InvalidHeadTable);
            }
            has_head = true;
        }
        *slot = TableRecord {
            tag,
            offset,
            length,
        };
    }

    if !has_head {
        return Err(TtcError::InvalidHeadTable);
    }

    let active = &mut records[..table_count];
    active.sort_unstable_by_key(|rec| rec.tag);
    if active.windows(2).any(|pair| pair[0].tag == pair[1].tag) {
        return Err(TtcError::DuplicateTableTag);
    }

    let total_len = checked_sfnt_output_len(data.len(), active)?;
    Ok(ValidatedSfnt {
        sfnt_version,
        num_tables,
        records,
        total_len,
    })
}

/// Extracts a standalone single-face SFNT buffer for `face_index` from a `.ttf`/`.otf` or `.ttc`/`.otc`.
///
/// For standalone SFNT inputs (`face_index == 0`), validates the SFNT table directory without heap
/// allocation and returns [`Cow::Borrowed`]. For OpenType Font Collections (`ttcf`), validates the
/// TTC header (including v2.0 DSIG descriptors), non-overlapping face directory, and all referenced
/// table records against strict bounds and memory-amplification limits, reassembles a sorted
/// standalone SFNT face, and recomputes every table checksum plus `head.checkSumAdjustment`.
pub fn extract_ttc_face<'a>(data: &'a [u8], face_index: u32) -> Result<Cow<'a, [u8]>, TtcError> {
    let magic = data.get(..4).ok_or(TtcError::Truncated)?;
    if magic != TTC_MAGIC {
        if !is_valid_sfnt_version(magic) {
            return Err(TtcError::InvalidMagic);
        }
        if data.len() < SFNT_HEADER_LEN {
            return Err(TtcError::Truncated);
        }
        if face_index != 0 {
            return Err(TtcError::FaceIndexOutOfRange);
        }
        let _ = validate_sfnt_directory(data, 0)?;
        return Ok(Cow::Borrowed(data));
    }

    if data.len() < SFNT_HEADER_LEN {
        return Err(TtcError::Truncated);
    }
    let version = read_be_u32(data, 4).ok_or(TtcError::Truncated)?;
    if version != TTC_VERSION_1 && version != TTC_VERSION_2 {
        return Err(TtcError::UnsupportedVersion);
    }
    let num_fonts = read_be_u32(data, 8).ok_or(TtcError::Truncated)?;
    if num_fonts == 0 || num_fonts > MAX_TTC_FONTS {
        return Err(TtcError::InvalidFontCount);
    }
    let offsets_len = usize::try_from(num_fonts)
        .ok()
        .and_then(|count| count.checked_mul(4))
        .ok_or(TtcError::OutOfBounds)?;
    let offsets_end = SFNT_HEADER_LEN
        .checked_add(offsets_len)
        .ok_or(TtcError::OutOfBounds)?;
    let ttc_header_end = if version == TTC_VERSION_2 {
        let end = offsets_end.checked_add(12).ok_or(TtcError::OutOfBounds)?;
        if end > data.len() {
            return Err(TtcError::Truncated);
        }
        let dsig_tag = data
            .get(offsets_end..offsets_end + 4)
            .ok_or(TtcError::Truncated)?;
        let dsig_len = read_be_u32(data, offsets_end + 4).ok_or(TtcError::Truncated)?;
        let dsig_off = read_be_u32(data, offsets_end + 8).ok_or(TtcError::Truncated)?;
        if dsig_tag == [0, 0, 0, 0] {
            if dsig_len != 0 || dsig_off != 0 {
                return Err(TtcError::InvalidDsig);
            }
        } else if dsig_tag == DSIG_TAG {
            let dsig_start = usize::try_from(dsig_off).map_err(|_| TtcError::InvalidDsig)?;
            let dsig_size = usize::try_from(dsig_len).map_err(|_| TtcError::InvalidDsig)?;
            let dsig_end = dsig_start
                .checked_add(dsig_size)
                .ok_or(TtcError::InvalidDsig)?;
            if dsig_end > data.len() || (dsig_size > 0 && dsig_start < end) {
                return Err(TtcError::InvalidDsig);
            }
        } else {
            return Err(TtcError::InvalidDsig);
        }
        end
    } else {
        if offsets_end > data.len() {
            return Err(TtcError::Truncated);
        }
        offsets_end
    };
    if face_index >= num_fonts {
        return Err(TtcError::FaceIndexOutOfRange);
    }

    let entry_offset = usize::try_from(face_index)
        .ok()
        .and_then(|idx| idx.checked_mul(4))
        .and_then(|off| SFNT_HEADER_LEN.checked_add(off))
        .ok_or(TtcError::OutOfBounds)?;
    let table_dir_offset =
        usize::try_from(read_be_u32(data, entry_offset).ok_or(TtcError::OutOfBounds)?)
            .map_err(|_| TtcError::OutOfBounds)?;
    if table_dir_offset < ttc_header_end {
        return Err(TtcError::OutOfBounds);
    }

    let validated = validate_sfnt_directory(data, table_dir_offset)?;
    let table_count = usize::from(validated.num_tables);
    let active = &validated.records[..table_count];
    let header_and_dir_len = SFNT_HEADER_LEN + table_count * SFNT_TABLE_RECORD_LEN;

    let entry_selector = validated.num_tables.ilog2() as u16;
    let search_range = (1u16 << entry_selector) * 16;
    let range_shift = validated.num_tables * 16 - search_range;

    let mut out = Vec::with_capacity(validated.total_len);
    out.extend_from_slice(&validated.sfnt_version);
    out.extend_from_slice(&validated.num_tables.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());
    out.resize(header_and_dir_len, 0);

    let mut head_offset = None;
    for (index, rec) in active.iter().enumerate() {
        let dst_offset = out.len();
        let dst_offset_u32 = u32::try_from(dst_offset).map_err(|_| TtcError::SizeLimitExceeded)?;
        let src_start = rec.offset as usize;
        let src_end = src_start
            .checked_add(rec.length as usize)
            .ok_or(TtcError::OutOfBounds)?;
        let src = data.get(src_start..src_end).ok_or(TtcError::OutOfBounds)?;
        out.extend_from_slice(src);
        let pad = (4 - (src.len() & 3)) & 3;
        out.resize(out.len() + pad, 0);

        if rec.tag == *b"head" {
            if let Some(adj) = out.get_mut(dst_offset + 8..dst_offset + 12) {
                adj.fill(0);
            }
            head_offset = Some(dst_offset);
        }
        let table_slice = out.get(dst_offset..).ok_or(TtcError::OutOfBounds)?;
        let checksum = sfnt_checksum(table_slice);
        let rec_off = SFNT_HEADER_LEN + index * SFNT_TABLE_RECORD_LEN;
        if let Some(slot) = out.get_mut(rec_off..rec_off + SFNT_TABLE_RECORD_LEN) {
            slot[..4].copy_from_slice(&rec.tag);
            slot[4..8].copy_from_slice(&checksum.to_be_bytes());
            slot[8..12].copy_from_slice(&dst_offset_u32.to_be_bytes());
            slot[12..16].copy_from_slice(&rec.length.to_be_bytes());
        }
    }

    if let Some(head_off) = head_offset {
        let whole_checksum = sfnt_checksum(&out);
        let adjustment = SFNT_CHECKSUM_MAGIC.wrapping_sub(whole_checksum);
        if let Some(adj) = out.get_mut(head_off + 8..head_off + 12) {
            adj.copy_from_slice(&adjustment.to_be_bytes());
        }
    }

    Ok(Cow::Owned(out))
}

/// Borrowed face and instance data used to rasterize a draw list's glyphs.
#[derive(Debug, Clone, Copy)]
pub struct FontSource<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) index: u32,
    pub(crate) normalized_coords: &'a [i16],
    pub(crate) embolden: bool,
    pub(crate) skew_degrees: Option<f32>,
}

impl<'a> FontSource<'a> {
    /// Sets the synthetic bold flag.
    #[must_use]
    pub const fn with_embolden(mut self, embolden: bool) -> Self {
        self.embolden = embolden;
        self
    }

    /// Sets the synthetic skew in degrees.
    #[must_use]
    pub const fn with_skew_degrees(mut self, skew_degrees: Option<f32>) -> Self {
        self.skew_degrees = skew_degrees;
        self
    }

    /// Borrows a font face with its variation coordinates and synthetic styles.
    pub const fn new(
        data: &'a [u8],
        index: u32,
        normalized_coords: &'a [i16],
        embolden: bool,
        skew_degrees: Option<f32>,
    ) -> Self {
        Self {
            data,
            index,
            normalized_coords,
            embolden,
            skew_degrees,
        }
    }

    /// Bytes of the font file or font collection.
    pub const fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Zero-based face index within `data`.
    pub const fn index(&self) -> u32 {
        self.index
    }

    /// Variation coordinates in font axis order, normalized as signed 2.14 fixed point.
    pub const fn normalized_coords(&self) -> &'a [i16] {
        self.normalized_coords
    }

    /// Whether to apply synthetic bold when rasterizing the face.
    pub const fn embolden(&self) -> bool {
        self.embolden
    }

    /// Optional synthetic skew angle in degrees.
    pub const fn skew_degrees(&self) -> Option<f32> {
        self.skew_degrees
    }
}

impl FontSource<'_> {
    /// Maximum per-axis synthetic bold displacement in ems, before skew or hinting.
    pub fn embolden_outset_em(self) -> f32 {
        if self.embolden {
            (EMBOLDEN_MITER_LIMIT + 1.0) * EMBOLDEN_STRENGTH_EM
        } else {
            0.0
        }
    }
}

/// First 128 bits of a domain-separated SHA-256 digest of a complete font instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontInstanceKey([u8; 16]);

impl FontInstanceKey {
    /// Hashes the source once, independently of document and local font IDs.
    pub fn from_font_source(source: &FontSource<'_>) -> Self {
        Self::from_parts(
            source.data,
            source.index,
            source.normalized_coords,
            source.embolden,
            source.skew_degrees,
        )
    }

    /// Encodes variable fields with u64 counts and fixed-width scalars in little endian.
    /// The skew presence byte distinguishes an absent angle from an explicit zero.
    pub fn from_parts(
        bytes: &[u8],
        face_index: u32,
        normalized_axes: &[i16],
        synthetic_bold: bool,
        skew_degrees: Option<f32>,
    ) -> Self {
        let mut hash = crate::quad_shader::Sha256::new();
        hash.update(b"fret:font-instance:v1\0");
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
        hash.update(&face_index.to_le_bytes());
        hash.update(&(normalized_axes.len() as u64).to_le_bytes());
        for axis in normalized_axes {
            hash.update(&axis.to_le_bytes());
        }
        hash.update(&[synthetic_bold.into(), skew_degrees.is_some().into()]);
        if let Some(angle) = skew_degrees {
            let canonical = if angle == 0.0 {
                0.0
            } else if angle.is_nan() {
                f32::NAN
            } else {
                angle
            };
            hash.update(&canonical.to_le_bytes());
        }
        let mut key = [0; 16];
        key.copy_from_slice(&hash.finish()[..16]);
        Self(key)
    }

    /// Stable bytes for cooked cache manifests.
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

/// Resolves local font IDs from the same font database that produced the draw list.
pub trait FontResolver {
    /// Returns the face and instance for `id`, or `None` if the ID cannot be resolved.
    fn resolve_font(&self, id: u32) -> Option<FontSource<'_>>;

    /// Returns a precomputed instance identity when available, without reading font bytes.
    fn resolve_font_key(&self, id: u32) -> Option<FontInstanceKey> {
        let _ = id;
        None
    }
}

/// Creates a resolver for manually authored draw lists from a face lookup.
pub fn font_resolver<'a, F>(lookup: F) -> impl FontResolver
where
    F: Fn(u32) -> Option<FontSource<'a>>,
{
    struct Lookup<'a, F>(F, PhantomData<&'a [u8]>);

    impl<'a, F: Fn(u32) -> Option<FontSource<'a>>> FontResolver for Lookup<'a, F> {
        fn resolve_font(&self, id: u32) -> Option<FontSource<'_>> {
            (self.0)(id)
        }
    }

    Lookup(lookup, PhantomData)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skew_keys_normalize_zero_and_nan_but_preserve_presence() {
        let key = |angle| FontInstanceKey::from_parts(b"face", 0, &[], false, angle);
        assert_eq!(key(Some(-0.0)), key(Some(0.0)));
        assert_ne!(key(None), key(Some(0.0)));
        assert_eq!(key(Some(f32::from_bits(0xffc0_0012))), key(Some(f32::NAN)));
    }

    #[test]
    fn instance_identity_is_stable_and_covers_every_input() {
        assert_eq!(size_of::<FontInstanceKey>(), 16);
        let source = FontSource {
            data: &[0; 128],
            index: 1,
            normalized_coords: &[-300, 128],
            embolden: true,
            skew_degrees: Some(12.0),
        };
        let key = FontInstanceKey::from_font_source(&source);
        assert_eq!(
            key.as_bytes(),
            &[
                84, 146, 88, 104, 140, 46, 235, 98, 145, 196, 41, 165, 196, 116, 1, 115
            ]
        );
        let copy = source.data.to_vec();
        assert_eq!(
            key,
            FontInstanceKey::from_parts(&copy, 1, &[-300, 128], true, Some(12.0))
        );
        for other in [
            FontSource {
                data: &[1; 128],
                ..source
            },
            FontSource { index: 2, ..source },
            FontSource {
                normalized_coords: &[128, -300],
                ..source
            },
            FontSource {
                embolden: false,
                ..source
            },
            FontSource {
                skew_degrees: None,
                ..source
            },
            FontSource {
                skew_degrees: Some(11.0),
                ..source
            },
        ] {
            assert_ne!(key, FontInstanceKey::from_font_source(&other));
        }
        assert_eq!(font_resolver(|_| Some(source)).resolve_font_key(1), None);
    }

    fn build_ttc(faces: &[&[u8]], version: u32, reverse_tables: bool) -> Vec<u8> {
        struct RawFace<'a> {
            sfnt_version: [u8; 4],
            tables: Vec<([u8; 4], u32, &'a [u8])>,
        }

        let parsed: Vec<RawFace<'_>> = faces
            .iter()
            .map(|font| {
                let sfnt_version: [u8; 4] = font[..4].try_into().unwrap();
                let num_tables = u16::from_be_bytes([font[4], font[5]]) as usize;
                let mut tables = Vec::with_capacity(num_tables);
                for i in 0..num_tables {
                    let rec = &font[12 + i * 16..12 + (i + 1) * 16];
                    let tag: [u8; 4] = rec[0..4].try_into().unwrap();
                    let checksum = u32::from_be_bytes(rec[4..8].try_into().unwrap());
                    let off = u32::from_be_bytes(rec[8..12].try_into().unwrap()) as usize;
                    let len = u32::from_be_bytes(rec[12..16].try_into().unwrap()) as usize;
                    tables.push((tag, checksum, &font[off..off + len]));
                }
                if reverse_tables {
                    tables.reverse();
                }
                RawFace {
                    sfnt_version,
                    tables,
                }
            })
            .collect();

        let num_fonts = parsed.len() as u32;
        let header_size = 12 + parsed.len() * 4 + if version == TTC_VERSION_2 { 12 } else { 0 };
        let mut dir_offsets = Vec::with_capacity(parsed.len());
        let mut cursor = header_size;
        for face in &parsed {
            dir_offsets.push(cursor as u32);
            cursor += 12 + face.tables.len() * 16;
        }
        // Align payload start to 4 bytes.
        cursor = (cursor + 3) & !3;

        let mut out = Vec::new();
        out.extend_from_slice(&TTC_MAGIC);
        out.extend_from_slice(&version.to_be_bytes());
        out.extend_from_slice(&num_fonts.to_be_bytes());
        for off in &dir_offsets {
            out.extend_from_slice(&off.to_be_bytes());
        }
        if version == TTC_VERSION_2 {
            out.extend_from_slice(&[0u8; 12]);
        }

        // Write placeholder table directories and append payloads sequentially.
        let mut payload = Vec::new();
        for face in &parsed {
            let n = face.tables.len() as u16;
            let entry_selector = n.ilog2() as u16;
            let search_range = (1u16 << entry_selector) * 16;
            let range_shift = n * 16 - search_range;
            out.extend_from_slice(&face.sfnt_version);
            out.extend_from_slice(&n.to_be_bytes());
            out.extend_from_slice(&search_range.to_be_bytes());
            out.extend_from_slice(&entry_selector.to_be_bytes());
            out.extend_from_slice(&range_shift.to_be_bytes());
            for &(tag, checksum, bytes) in &face.tables {
                let abs_off = (cursor + payload.len()) as u32;
                out.extend_from_slice(&tag);
                out.extend_from_slice(&checksum.to_be_bytes());
                out.extend_from_slice(&abs_off.to_be_bytes());
                out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
                payload.extend_from_slice(bytes);
                let pad = (4 - (bytes.len() & 3)) & 3;
                payload.resize(payload.len() + pad, 0);
            }
        }
        out.resize(cursor, 0);
        out.extend_from_slice(&payload);
        out
    }

    fn verify_sfnt_integrity(sfnt: &[u8]) {
        assert!(sfnt.len() >= 12);
        assert_eq!(sfnt.len() % 4, 0);
        let num_tables = read_be_u16(sfnt, 4).unwrap();
        let entry_selector = num_tables.ilog2() as u16;
        let search_range = (1u16 << entry_selector) * 16;
        let range_shift = num_tables * 16 - search_range;
        assert_eq!(read_be_u16(sfnt, 6), Some(search_range));
        assert_eq!(read_be_u16(sfnt, 8), Some(entry_selector));
        assert_eq!(read_be_u16(sfnt, 10), Some(range_shift));

        let mut prev_tag: Option<[u8; 4]> = None;
        let mut has_head = false;
        for i in 0..usize::from(num_tables) {
            let rec_off = 12 + i * 16;
            let tag: [u8; 4] = sfnt[rec_off..rec_off + 4].try_into().unwrap();
            if let Some(prev) = prev_tag {
                assert!(prev < tag, "table tags must be strictly sorted ascending");
            }
            prev_tag = Some(tag);
            let stored_checksum = read_be_u32(sfnt, rec_off + 4).unwrap();
            let offset = read_be_u32(sfnt, rec_off + 8).unwrap() as usize;
            let length = read_be_u32(sfnt, rec_off + 12).unwrap() as usize;
            assert_eq!(offset % 4, 0);
            let padded_len = (length + 3) & !3;
            let mut slice = sfnt[offset..offset + padded_len].to_vec();
            if tag == *b"head" {
                has_head = true;
                slice[8..12].fill(0);
            }
            assert_eq!(
                sfnt_checksum(&slice),
                stored_checksum,
                "checksum for {tag:?}"
            );
        }
        if has_head {
            assert_eq!(sfnt_checksum(sfnt), SFNT_CHECKSUM_MAGIC);
        }
    }

    #[test]
    fn extract_ttc_face_standalone_fast_path_is_zero_copy() {
        let ttf = font_test_data::TINOS_SUBSET;
        let borrowed = extract_ttc_face(ttf, 0).expect("standalone TTF index 0 succeeds");
        assert!(matches!(borrowed, Cow::Borrowed(_)));
        assert!(std::ptr::eq(borrowed.as_ref().as_ptr(), ttf.as_ptr()));
        assert_eq!(borrowed.len(), ttf.len());
        assert_eq!(extract_ttc_face(ttf, 1), Err(TtcError::FaceIndexOutOfRange));
    }

    #[test]
    fn extract_ttc_face_slices_v1_and_v2_collections_with_valid_checksums_and_keys() {
        let face0_src = font_test_data::TINOS_SUBSET;
        let face1_src = font_test_data::AHEM;

        for version in [TTC_VERSION_1, TTC_VERSION_2] {
            let ttc = build_ttc(&[face0_src, face1_src], version, true);
            let extracted0 = extract_ttc_face(&ttc, 0).expect("face 0 extracts");
            let extracted1 = extract_ttc_face(&ttc, 1).expect("face 1 extracts");
            assert!(matches!(extracted0, Cow::Owned(_)));
            assert!(matches!(extracted1, Cow::Owned(_)));
            verify_sfnt_integrity(&extracted0);
            verify_sfnt_integrity(&extracted1);

            // Re-extracting from the sliced standalone buffer is zero-copy idempotent.
            let re0 = extract_ttc_face(&extracted0, 0).expect("idempotent face 0");
            assert!(matches!(re0, Cow::Borrowed(_)));
            assert_eq!(re0.as_ref(), extracted0.as_ref());

            // FontInstanceKey stays deterministic and distinguishes the two faces.
            let key0_a = FontInstanceKey::from_parts(&extracted0, 0, &[], false, None);
            let key0_b = FontInstanceKey::from_parts(
                &extract_ttc_face(&ttc, 0).unwrap(),
                0,
                &[],
                false,
                None,
            );
            let key1 = FontInstanceKey::from_parts(&extracted1, 0, &[], false, None);
            assert_eq!(key0_a, key0_b);
            assert_ne!(key0_a, key1);

            let ttc_key0 = FontInstanceKey::from_parts(&ttc, 0, &[], false, None);
            let ttc_key1 = FontInstanceKey::from_parts(&ttc, 1, &[], false, None);
            assert_ne!(ttc_key0, ttc_key1);

            assert_eq!(
                extract_ttc_face(&ttc, 2),
                Err(TtcError::FaceIndexOutOfRange)
            );
        }
    }

    #[cfg(feature = "raster")]
    #[test]
    fn extract_ttc_face_matches_skrifa_metrics_and_outlines() {
        use skrifa::{
            FontRef, MetadataProvider,
            instance::{LocationRef, Size},
            outline::{DrawSettings, OutlinePen},
        };

        #[derive(Default, PartialEq, Debug)]
        struct RecordedPen(Vec<(u8, Vec<u32>)>);

        impl OutlinePen for RecordedPen {
            fn move_to(&mut self, x: f32, y: f32) {
                self.0.push((0, vec![x.to_bits(), y.to_bits()]));
            }
            fn line_to(&mut self, x: f32, y: f32) {
                self.0.push((1, vec![x.to_bits(), y.to_bits()]));
            }
            fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
                self.0.push((
                    2,
                    vec![cx0.to_bits(), cy0.to_bits(), x.to_bits(), y.to_bits()],
                ));
            }
            fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
                self.0.push((
                    3,
                    vec![
                        cx0.to_bits(),
                        cy0.to_bits(),
                        cx1.to_bits(),
                        cy1.to_bits(),
                        x.to_bits(),
                        y.to_bits(),
                    ],
                ));
            }
            fn close(&mut self) {
                self.0.push((4, Vec::new()));
            }
        }

        let ttc = build_ttc(
            &[font_test_data::TINOS_SUBSET, font_test_data::AHEM],
            TTC_VERSION_2,
            true,
        );
        let size = Size::new(16.0);
        let loc = LocationRef::default();

        for idx in 0..2u32 {
            let sliced = extract_ttc_face(&ttc, idx).expect("slice succeeds");
            let from_sliced = FontRef::new(&sliced).expect("skrifa parses sliced face");
            let from_ttc = FontRef::from_index(&ttc, idx).expect("skrifa parses TTC face");

            assert_eq!(from_sliced.metrics(size, loc), from_ttc.metrics(size, loc));
            let cmap_s = from_sliced.charmap();
            let cmap_t = from_ttc.charmap();
            let outlines_s = from_sliced.outline_glyphs();
            let outlines_t = from_ttc.outline_glyphs();

            for ch in [' ', 'A', 'H', 'e', 'o', '0'] {
                let gid_s = cmap_s.map(ch);
                let gid_t = cmap_t.map(ch);
                assert_eq!(gid_s, gid_t, "face {idx} char {ch:?}");
                if let Some(gid) = gid_s {
                    let mut pen_s = RecordedPen::default();
                    let mut pen_t = RecordedPen::default();
                    if let Some(g_s) = outlines_s.get(gid) {
                        let g_t = outlines_t.get(gid).expect("matching outline glyph");
                        g_s.draw(DrawSettings::unhinted(size, loc), &mut pen_s)
                            .unwrap();
                        g_t.draw(DrawSettings::unhinted(size, loc), &mut pen_t)
                            .unwrap();
                        assert_eq!(pen_s, pen_t, "face {idx} outline for {ch:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn extract_ttc_face_rejects_every_malformed_and_adversarial_input() {
        // Truncated inputs.
        for short in [
            &[][..],
            &[0, 1, 0],
            b"\0\x01\0\0\0\x01",
            b"ttcf",
            b"ttcf\0\x01\0\0",
            b"ttcf\0\x01\0\0\0\0\0\x01",
            b"ttcf\0\x02\0\0\0\0\0\x01\0\0\0\x20", // v2 missing 12-byte DSIG fields
        ] {
            assert_eq!(extract_ttc_face(short, 0), Err(TtcError::Truncated));
        }

        // Bad magic (standalone and inside TTC).
        assert_eq!(
            extract_ttc_face(b"JUNK00000000", 0),
            Err(TtcError::InvalidMagic)
        );
        let mut bad_inner = Vec::new();
        bad_inner.extend_from_slice(b"ttcf");
        bad_inner.extend_from_slice(&TTC_VERSION_1.to_be_bytes());
        bad_inner.extend_from_slice(&1u32.to_be_bytes());
        bad_inner.extend_from_slice(&16u32.to_be_bytes());
        bad_inner.extend_from_slice(b"BAD!\0\x01\0\x10\0\0\0\0");
        assert_eq!(extract_ttc_face(&bad_inner, 0), Err(TtcError::InvalidMagic));

        // Unsupported TTC version.
        for ver in [0u32, 0x0003_0000] {
            let mut bad_ver = Vec::new();
            bad_ver.extend_from_slice(b"ttcf");
            bad_ver.extend_from_slice(&ver.to_be_bytes());
            bad_ver.extend_from_slice(&1u32.to_be_bytes());
            bad_ver.extend_from_slice(&16u32.to_be_bytes());
            assert_eq!(
                extract_ttc_face(&bad_ver, 0),
                Err(TtcError::UnsupportedVersion)
            );
        }

        // Invalid font counts (0 and > MAX_TTC_FONTS).
        for count in [0u32, MAX_TTC_FONTS + 1] {
            let mut bad_cnt = Vec::new();
            bad_cnt.extend_from_slice(b"ttcf");
            bad_cnt.extend_from_slice(&TTC_VERSION_1.to_be_bytes());
            bad_cnt.extend_from_slice(&count.to_be_bytes());
            assert_eq!(
                extract_ttc_face(&bad_cnt, 0),
                Err(TtcError::InvalidFontCount)
            );
        }

        // Invalid table counts (0 and > MAX_SFNT_TABLES).
        for tables in [0u16, MAX_SFNT_TABLES + 1] {
            let mut bad_tbl = Vec::new();
            bad_tbl.extend_from_slice(b"ttcf");
            bad_tbl.extend_from_slice(&TTC_VERSION_1.to_be_bytes());
            bad_tbl.extend_from_slice(&1u32.to_be_bytes());
            bad_tbl.extend_from_slice(&16u32.to_be_bytes());
            bad_tbl.extend_from_slice(&[0, 1, 0, 0]);
            bad_tbl.extend_from_slice(&tables.to_be_bytes());
            bad_tbl.extend_from_slice(&[0u8; 6]);
            assert_eq!(
                extract_ttc_face(&bad_tbl, 0),
                Err(TtcError::InvalidTableCount)
            );
        }

        // Duplicate table tags (with a valid `head` present so DuplicateTableTag triggers).
        let mut dup = Vec::new();
        dup.extend_from_slice(b"ttcf");
        dup.extend_from_slice(&TTC_VERSION_1.to_be_bytes());
        dup.extend_from_slice(&1u32.to_be_bytes());
        dup.extend_from_slice(&16u32.to_be_bytes());
        dup.extend_from_slice(&[0, 1, 0, 0, 0, 3, 0, 32, 0, 1, 0, 16]);
        let head_off = (16 + 12 + 3 * 16) as u32;
        let payload_off = head_off + 56;
        dup.extend_from_slice(b"head");
        dup.extend_from_slice(&0u32.to_be_bytes());
        dup.extend_from_slice(&head_off.to_be_bytes());
        dup.extend_from_slice(&54u32.to_be_bytes());
        for _ in 0..2 {
            dup.extend_from_slice(b"name");
            dup.extend_from_slice(&0u32.to_be_bytes());
            dup.extend_from_slice(&payload_off.to_be_bytes());
            dup.extend_from_slice(&4u32.to_be_bytes());
        }
        dup.resize(payload_off as usize, 0);
        dup.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(extract_ttc_face(&dup, 0), Err(TtcError::DuplicateTableTag));

        // Missing mandatory `head` table -> InvalidHeadTable.
        let mut no_head = Vec::new();
        no_head.extend_from_slice(b"ttcf");
        no_head.extend_from_slice(&TTC_VERSION_1.to_be_bytes());
        no_head.extend_from_slice(&1u32.to_be_bytes());
        no_head.extend_from_slice(&16u32.to_be_bytes());
        no_head.extend_from_slice(&[0, 1, 0, 0, 0, 1, 0, 16, 0, 0, 0, 0]);
        no_head.extend_from_slice(b"name");
        no_head.extend_from_slice(&0u32.to_be_bytes());
        no_head.extend_from_slice(&44u32.to_be_bytes());
        no_head.extend_from_slice(&4u32.to_be_bytes());
        no_head.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(
            extract_ttc_face(&no_head, 0),
            Err(TtcError::InvalidHeadTable)
        );

        // Out-of-bounds table slice and offset+length overflow.
        for (off, len) in [(44u32, 8u32), (u32::MAX - 2, 16u32)] {
            let mut oob = Vec::new();
            oob.extend_from_slice(b"ttcf");
            oob.extend_from_slice(&TTC_VERSION_1.to_be_bytes());
            oob.extend_from_slice(&1u32.to_be_bytes());
            oob.extend_from_slice(&16u32.to_be_bytes());
            oob.extend_from_slice(&[0, 1, 0, 0, 0, 1, 0, 16, 0, 0, 0, 0]);
            oob.extend_from_slice(b"name");
            oob.extend_from_slice(&0u32.to_be_bytes());
            oob.extend_from_slice(&off.to_be_bytes());
            oob.extend_from_slice(&len.to_be_bytes());
            oob.extend_from_slice(&[1, 2, 3, 4]);
            assert_eq!(extract_ttc_face(&oob, 0), Err(TtcError::OutOfBounds));
        }

        // `head` table shorter than 54 bytes.
        let mut short_head = Vec::new();
        short_head.extend_from_slice(b"ttcf");
        short_head.extend_from_slice(&TTC_VERSION_1.to_be_bytes());
        short_head.extend_from_slice(&1u32.to_be_bytes());
        short_head.extend_from_slice(&16u32.to_be_bytes());
        short_head.extend_from_slice(&[0, 1, 0, 0, 0, 1, 0, 16, 0, 0, 0, 0]);
        short_head.extend_from_slice(b"head");
        short_head.extend_from_slice(&0u32.to_be_bytes());
        short_head.extend_from_slice(&44u32.to_be_bytes());
        short_head.extend_from_slice(&53u32.to_be_bytes());
        short_head.resize(44 + 53, 0);
        assert_eq!(
            extract_ttc_face(&short_head, 0),
            Err(TtcError::InvalidHeadTable)
        );

        // Amplification bomb: 200 distinct tables (including `head`) aliasing the same 1000-byte slice (> 64 KiB cap).
        let num_tables = 200u16;
        let mut bomb = Vec::new();
        bomb.extend_from_slice(b"ttcf");
        bomb.extend_from_slice(&TTC_VERSION_1.to_be_bytes());
        bomb.extend_from_slice(&1u32.to_be_bytes());
        bomb.extend_from_slice(&16u32.to_be_bytes());
        bomb.extend_from_slice(&[0, 1, 0, 0]);
        bomb.extend_from_slice(&num_tables.to_be_bytes());
        bomb.extend_from_slice(&[0u8; 6]);
        let shared_off = (16 + 12 + usize::from(num_tables) * 16) as u32;
        for i in 0..num_tables {
            let tag = if i == 0 {
                *b"head"
            } else {
                [b'T', b'B', b'A' + ((i / 26) as u8), b'A' + ((i % 26) as u8)]
            };
            bomb.extend_from_slice(&tag);
            bomb.extend_from_slice(&0u32.to_be_bytes());
            bomb.extend_from_slice(&shared_off.to_be_bytes());
            bomb.extend_from_slice(&1000u32.to_be_bytes());
        }
        bomb.resize(shared_off as usize + 1000, 0xAB);
        assert!(bomb.len() < 8 * 1024);
        assert_eq!(extract_ttc_face(&bomb, 0), Err(TtcError::SizeLimitExceeded));

        // Error Display + std::error::Error sanity.
        for err in [
            TtcError::Truncated,
            TtcError::InvalidMagic,
            TtcError::UnsupportedVersion,
            TtcError::InvalidFontCount,
            TtcError::InvalidDsig,
            TtcError::FaceIndexOutOfRange,
            TtcError::InvalidTableCount,
            TtcError::DuplicateTableTag,
            TtcError::OutOfBounds,
            TtcError::InvalidHeadTable,
            TtcError::SizeLimitExceeded,
        ] {
            let as_err: &dyn std::error::Error = &err;
            assert!(!as_err.to_string().is_empty());
        }
    }

    #[test]
    fn extract_ttc_face_validates_standalone_sfnt_v2_dsig_overlap_typ1_and_hard_cap() {
        // P2-1: Standalone SFNT directory validation (zero-alloc before Cow::Borrowed).
        assert_eq!(
            extract_ttc_face(&[0, 1, 0, 0, 0, 1, 0, 16, 0, 0, 0, 0], 0),
            Err(TtcError::OutOfBounds)
        );
        assert_eq!(
            extract_ttc_face(&[0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0),
            Err(TtcError::InvalidTableCount)
        );
        // Standalone with `typ1` magic rejected (P2-3).
        let mut typ1 = font_test_data::TINOS_SUBSET.to_vec();
        typ1[..4].copy_from_slice(b"typ1");
        assert_eq!(extract_ttc_face(&typ1, 0), Err(TtcError::InvalidMagic));
        // Standalone with duplicate table tags rejected.
        let mut standalone_dup = Vec::new();
        standalone_dup.extend_from_slice(&[0, 1, 0, 0, 0, 3, 0, 32, 0, 1, 0, 16]);
        let head_off = (12 + 3 * 16) as u32;
        standalone_dup.extend_from_slice(b"head");
        standalone_dup.extend_from_slice(&0u32.to_be_bytes());
        standalone_dup.extend_from_slice(&head_off.to_be_bytes());
        standalone_dup.extend_from_slice(&54u32.to_be_bytes());
        for _ in 0..2 {
            standalone_dup.extend_from_slice(b"name");
            standalone_dup.extend_from_slice(&0u32.to_be_bytes());
            standalone_dup.extend_from_slice(&(head_off + 56).to_be_bytes());
            standalone_dup.extend_from_slice(&4u32.to_be_bytes());
        }
        standalone_dup.resize((head_off + 60) as usize, 0);
        assert_eq!(
            extract_ttc_face(&standalone_dup, 0),
            Err(TtcError::DuplicateTableTag)
        );
        // Standalone with OOB table record rejected.
        let mut standalone_oob = Vec::new();
        standalone_oob.extend_from_slice(&[0, 1, 0, 0, 0, 1, 0, 16, 0, 0, 0, 0]);
        standalone_oob.extend_from_slice(b"head");
        standalone_oob.extend_from_slice(&0u32.to_be_bytes());
        standalone_oob.extend_from_slice(&28u32.to_be_bytes());
        standalone_oob.extend_from_slice(&100u32.to_be_bytes());
        standalone_oob.resize(82, 0);
        assert_eq!(
            extract_ttc_face(&standalone_oob, 0),
            Err(TtcError::OutOfBounds)
        );
        // Standalone with short `head` (< 54 bytes) rejected.
        let mut standalone_short_head = Vec::new();
        standalone_short_head.extend_from_slice(&[0, 1, 0, 0, 0, 1, 0, 16, 0, 0, 0, 0]);
        standalone_short_head.extend_from_slice(b"head");
        standalone_short_head.extend_from_slice(&0u32.to_be_bytes());
        standalone_short_head.extend_from_slice(&28u32.to_be_bytes());
        standalone_short_head.extend_from_slice(&53u32.to_be_bytes());
        standalone_short_head.resize(28 + 53, 0);
        assert_eq!(
            extract_ttc_face(&standalone_short_head, 0),
            Err(TtcError::InvalidHeadTable)
        );
        // Standalone missing `head` rejected.
        let mut standalone_no_head = Vec::new();
        standalone_no_head.extend_from_slice(&[0, 1, 0, 0, 0, 1, 0, 16, 0, 0, 0, 0]);
        standalone_no_head.extend_from_slice(b"name");
        standalone_no_head.extend_from_slice(&0u32.to_be_bytes());
        standalone_no_head.extend_from_slice(&28u32.to_be_bytes());
        standalone_no_head.extend_from_slice(&4u32.to_be_bytes());
        standalone_no_head.extend_from_slice(&[0u8; 4]);
        assert_eq!(
            extract_ttc_face(&standalone_no_head, 0),
            Err(TtcError::InvalidHeadTable)
        );

        // P2-2: TTC v2.0 DSIG validation & overlapping face directory.
        let valid_v2 = build_ttc(&[font_test_data::TINOS_SUBSET], TTC_VERSION_2, false);
        for field_off in [20usize, 24usize] {
            let mut bad = valid_v2.clone();
            bad[field_off..field_off + 4].copy_from_slice(&16u32.to_be_bytes());
            assert_eq!(extract_ttc_face(&bad, 0), Err(TtcError::InvalidDsig));
        }
        let mut bad_tag = valid_v2.clone();
        bad_tag[16..20].copy_from_slice(b"NOPE");
        assert_eq!(extract_ttc_face(&bad_tag, 0), Err(TtcError::InvalidDsig));
        let mut valid_dsig = valid_v2.clone();
        let dsig_off = valid_dsig.len() as u32;
        valid_dsig.extend_from_slice(&[0u8; 16]);
        valid_dsig[16..20].copy_from_slice(&DSIG_TAG);
        valid_dsig[20..24].copy_from_slice(&16u32.to_be_bytes());
        valid_dsig[24..28].copy_from_slice(&dsig_off.to_be_bytes());
        assert!(extract_ttc_face(&valid_dsig, 0).is_ok());
        let mut oob_dsig = valid_dsig.clone();
        oob_dsig[20..24].copy_from_slice(&32u32.to_be_bytes());
        assert_eq!(extract_ttc_face(&oob_dsig, 0), Err(TtcError::InvalidDsig));
        let mut overlap_dsig = valid_dsig.clone();
        overlap_dsig[24..28].copy_from_slice(&4u32.to_be_bytes());
        assert_eq!(
            extract_ttc_face(&overlap_dsig, 0),
            Err(TtcError::InvalidDsig)
        );
        let mut overlap_face = valid_v2.clone();
        overlap_face[12..16].copy_from_slice(&16u32.to_be_bytes());
        assert_eq!(
            extract_ttc_face(&overlap_face, 0),
            Err(TtcError::OutOfBounds)
        );

        // P2-3: TTC inner face with `typ1` magic rejected.
        let mut typ1_ttc = build_ttc(&[font_test_data::TINOS_SUBSET], TTC_VERSION_1, false);
        let dir_off = read_be_u32(&typ1_ttc, 12).unwrap() as usize;
        typ1_ttc[dir_off..dir_off + 4].copy_from_slice(b"typ1");
        assert_eq!(extract_ttc_face(&typ1_ttc, 0), Err(TtcError::InvalidMagic));

        // P2-8: Hard 128 MiB output cap verified without allocating 128 MiB.
        let huge_input = 100 * 1024 * 1024;
        let max_payload = (TTC_HARD_OUTPUT_CAP - (SFNT_HEADER_LEN + SFNT_TABLE_RECORD_LEN)) as u32;
        assert_eq!(
            checked_sfnt_output_len(
                huge_input,
                &[TableRecord {
                    tag: *b"head",
                    offset: 0,
                    length: max_payload,
                }],
            ),
            Ok(TTC_HARD_OUTPUT_CAP)
        );
        assert_eq!(
            checked_sfnt_output_len(
                huge_input,
                &[TableRecord {
                    tag: *b"head",
                    offset: 0,
                    length: max_payload + 1,
                }],
            ),
            Err(TtcError::SizeLimitExceeded)
        );
    }
}
