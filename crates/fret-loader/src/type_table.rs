use crate::admission::PoolRelocationBase;
use crate::container::BundleRole;
use crate::error::{LoadError, SafeBytes};

crate::fingerprint::abi_constants! { TYPE_CONSTANTS;
    /// High bit marking a nullable type ID. The remaining bits identify its base type.
    pub const NULLABLE_TYPE_BIT: u16 = 0x8000;
    /// Built-in wire type ID for booleans.
    pub const TY_BOOL_ID: u16 = 0;
    /// Built-in wire type ID for signed integers.
    pub const TY_INT_ID: u16 = 1;
    /// Built-in wire type ID for unsigned 64-bit integers.
    pub const TY_U64_ID: u16 = 2;
    /// Built-in wire type ID for numbers.
    pub const TY_NUMBER_ID: u16 = 3;
    /// Built-in wire type ID for ratios.
    pub const TY_RATIO_ID: u16 = 4;
    /// Built-in wire type ID for ratio scales.
    pub const TY_RATIO_SCALE_ID: u16 = 5;
    /// Built-in wire type ID for lengths.
    pub const TY_LENGTH_ID: u16 = 6;
    /// Built-in wire type ID for angles.
    pub const TY_ANGLE_ID: u16 = 7;
    /// Built-in wire type ID for durations.
    pub const TY_DURATION_ID: u16 = 8;
    /// Built-in wire type ID for colors.
    pub const TY_COLOR_ID: u16 = 9;
    /// Built-in wire type ID for gradients.
    pub const TY_GRADIENT_ID: u16 = 10;
    /// Built-in wire type ID for strings.
    pub const TY_STRING_ID: u16 = 11;
    /// Built-in wire type ID for rich text spans.
    pub const TY_RICH_SPAN_ID: u16 = 12;
    /// Built-in wire type ID for rich text.
    pub const TY_RICH_TEXT_ID: u16 = 13;
    /// Built-in wire type ID for icon assets.
    pub const TY_ASSET_ICON_ID: u16 = 14;
    /// Reserved base for the null literal.
    pub const TY_NULL_BASE_ID: u16 = 15;
    /// Built-in wire type ID for image assets.
    pub const TY_ASSET_IMAGE_ID: u16 = 16;
    /// Built-in wire type ID for cue assets.
    pub const TY_ASSET_CUE_ID: u16 = 17;
    /// Built-in wire type ID for font assets.
    pub const TY_ASSET_FONT_ID: u16 = 18;
    /// Built-in wire type ID for cursor assets.
    pub const TY_ASSET_CURSOR_ID: u16 = 19;
    /// Built-in wire type ID for sizing values.
    pub const TY_SIZE_SPEC_ID: u16 = 20;
    /// Built-in wire type ID for grid tracks.
    pub const TY_TRACK_SIZE_ID: u16 = 21;
    /// Tagged line height, carrying either a ratio scale or a non-percent length.
    pub const TY_LINE_HEIGHT_ID: u16 = 22;
    /// Exclusive upper bound for built-in base IDs.
    pub const BUILTIN_TYPE_LIMIT: u16 = 23;
    /// Nullable encoding reserved for a literal null.
    pub const TY_NULL_LITERAL: u16 = NULLABLE_TYPE_BIT | TY_NULL_BASE_ID;
    /// Lowest assignable nominal type ID.
    pub const FIRST_NOMINAL_TYPE_ID: u16 = 32;

    pub(crate) const TYPE_TABLE_HEADER_LEN: usize = 16;
    pub(crate) const NOMINAL_TYPE_HEADER_LEN: usize = 12;
    pub(crate) const TYPE_CHILD_LEN: usize = 2;
    /// Token slot tag for a unit enum.
    pub const SLOT_TYPE_TAG_DISCRETE_ENUM: u8 = 11;
    /// Slot tag for keyed table data.
    pub const SLOT_TYPE_TAG_KEYED_TABLE: u8 = 13;
    /// Byte stride of sparse token import descriptors.
    pub const IMPORTED_TOKEN_SLOT_DESC_LEN: usize = 24;
}

/// Hashes a unit enum's nominal name and ordered variant names for the token ABI.
pub fn discrete_enum_abi_hash<'a>(
    name: &str,
    variants: impl Iterator<Item = &'a str> + Clone,
) -> Option<u64> {
    use crate::blake3::Blake3Hasher;

    let mut hasher = Blake3Hasher::new();
    let write_name = |hasher: &mut Blake3Hasher, name: &str| -> Option<()> {
        if name.is_empty() {
            return None;
        }
        hasher.update(&u32::try_from(name.len()).ok()?.to_le_bytes());
        hasher.update(name.as_bytes());
        Some(())
    };
    let count = u16::try_from(variants.clone().count()).ok()?;
    if count == 0 {
        return None;
    }
    hasher.update(&[0, 0xfe, NominalTypeKind::Enum as u8]);
    write_name(&mut hasher, name)?;
    hasher.update(&u32::from(count).to_le_bytes());
    for variant in variants {
        write_name(&mut hasher, variant)?;
        hasher.update(&[1]);
    }
    for _ in 0..count {
        // Unit variants use a non-null Bool lane in the nominal type table.
        hasher.update(&[0, 0, 0]);
    }
    let [a, b, c, d, e, f, g, h, ..] = hasher.finalize();
    Some(u64::from_le_bytes([a, b, c, d, e, f, g, h]))
}

/// Tests a base ID against the built-in range, excluding the null literal base.
#[inline]
pub const fn is_valid_builtin_base(base_ty: u16) -> bool {
    base_ty < BUILTIN_TYPE_LIMIT && base_ty != TY_NULL_BASE_ID
}

/// Maps a built-in base ID to its coarse expression category.
#[inline]
pub const fn builtin_coarse_ty(base_ty: u16) -> Option<u8> {
    match base_ty {
        TY_BOOL_ID => Some(0),
        TY_INT_ID | TY_U64_ID => Some(1),
        TY_NUMBER_ID => Some(2),
        TY_RATIO_ID | TY_RATIO_SCALE_ID => Some(3),
        TY_LENGTH_ID | TY_LINE_HEIGHT_ID | TY_SIZE_SPEC_ID | TY_TRACK_SIZE_ID => Some(4),
        TY_ANGLE_ID => Some(5),
        TY_DURATION_ID => Some(6),
        TY_COLOR_ID => Some(7),
        TY_GRADIENT_ID => Some(8),
        TY_STRING_ID => Some(9),
        TY_ASSET_ICON_ID | TY_ASSET_IMAGE_ID | TY_ASSET_CUE_ID | TY_ASSET_FONT_ID
        | TY_ASSET_CURSOR_ID => Some(10),
        TY_RICH_SPAN_ID => Some(12),
        TY_RICH_TEXT_ID => Some(13),
        TY_NULL_BASE_ID => Some(15),
        _ => None,
    }
}

/// `0x04 TypeTable` nominal type kind.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NominalTypeKind {
    /// Record with named fields.
    Struct = 0,
    /// Ordered positional product.
    Tuple = 1,
    /// Tagged alternatives with optional payloads.
    Enum = 2,
    /// Boxed sequence whose element may reference a later type.
    List = 3,
    /// Collection indexed by a declared key.
    KeyedTable = 5,
}

impl NominalTypeKind {
    /// Decodes a nominal kind, leaving tag 4 unassigned.
    #[inline]
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Struct),
            1 => Some(Self::Tuple),
            2 => Some(Self::Enum),
            3 => Some(Self::List),
            5 => Some(Self::KeyedTable),
            _ => None,
        }
    }
}

/// Shape and child range of one nominal type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NominalTypeHeader {
    /// Determines the interpretation of the child slots.
    pub kind: NominalTypeKind,
    /// First index in the shared child type array.
    pub child_offset: u32,
    /// Length of the contiguous child range.
    pub child_count: u16,
}

/// `0x04 TypeTable` non-recursive single-pass verification:
/// 1. `Struct`/`Tuple`/`Enum`/`KeyedTable` enforce strict backward refs `child_base < self_id` (eliminates value-type cycles).
/// 2. Only boxed `List` permits forward refs `elem_base < total_types` (with `elem_base != self_id`), supporting recursive trees like `SceneNode`.
pub fn verify_type_table(
    headers: &[NominalTypeHeader],
    children: &[u16],
    role: BundleRole,
) -> Result<(), LoadError> {
    verify_type_table_with_units(headers, children, role, |_, _| false)
}

/// Checks enum keys against unit metadata. Bool payloads share the same type lane.
pub fn verify_type_table_with_units(
    headers: &[NominalTypeHeader],
    children: &[u16],
    _role: BundleRole,
    is_unit: impl Fn(usize, u16) -> bool,
) -> Result<(), LoadError> {
    let total_nominal = headers.len();
    let max_nominal = (NULLABLE_TYPE_BIT as usize) - (FIRST_NOMINAL_TYPE_ID as usize);
    if total_nominal > max_nominal {
        return Err(LoadError::QuotaExceededFailClosed);
    }

    let mut cursor: usize = 0;
    for (k, h) in headers.iter().enumerate() {
        let self_id = FIRST_NOMINAL_TYPE_ID + (k as u16);
        let off = h.child_offset as usize;
        let cnt = h.child_count as usize;
        if off != cursor {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let end = off
            .checked_add(cnt)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        let kids = children
            .get(off..end)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        cursor = end;

        match h.kind {
            NominalTypeKind::Struct
            | NominalTypeKind::Tuple
            | NominalTypeKind::Enum
            | NominalTypeKind::KeyedTable => {
                if h.kind == NominalTypeKind::KeyedTable {
                    let &[key, _] = kids else {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    };
                    if !matches!(key, TY_INT_ID | TY_U64_ID | TY_STRING_ID) {
                        let idx = usize::from(
                            key.checked_sub(FIRST_NOMINAL_TYPE_ID)
                                .ok_or(LoadError::InvalidHeaderOrDigest)?,
                        );
                        let en = headers
                            .get(..k)
                            .and_then(|prior| prior.get(idx))
                            .ok_or(LoadError::InvalidHeaderOrDigest)?;
                        if en.kind != NominalTypeKind::Enum
                            || en.child_count == 0
                            || !(0..en.child_count).all(|i| {
                                is_unit(idx, i)
                                    && children.get(en.child_offset as usize + usize::from(i))
                                        == Some(&TY_BOOL_ID)
                            })
                        {
                            return Err(LoadError::InvalidHeaderOrDigest);
                        }
                    }
                }
                for &c in kids {
                    if c == TY_NULL_LITERAL {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    }
                    let c_base = c & !NULLABLE_TYPE_BIT;
                    if c_base < FIRST_NOMINAL_TYPE_ID {
                        if !is_valid_builtin_base(c_base) {
                            return Err(LoadError::InvalidHeaderOrDigest);
                        }
                    } else if c_base >= self_id {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    }
                }
            }
            NominalTypeKind::List => {
                let Some(&elem) = kids.first() else {
                    return Err(LoadError::InvalidHeaderOrDigest);
                };
                if kids.len() != 1 || elem == TY_NULL_LITERAL {
                    return Err(LoadError::InvalidHeaderOrDigest);
                }
                let elem_base = elem & !NULLABLE_TYPE_BIT;
                if elem_base < FIRST_NOMINAL_TYPE_ID {
                    if !is_valid_builtin_base(elem_base) {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    }
                } else {
                    let idx = (elem_base - FIRST_NOMINAL_TYPE_ID) as usize;
                    if idx >= total_nominal || elem_base == self_id {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    }
                }
            }
        }
    }
    if cursor != children.len() {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    Ok(())
}

/// Relocates a bundle-local `TypeId` by `PoolRelocationBase.type_base` without overflowing into `0x8000`.
#[inline]
pub fn relocate_type_id(
    local_ty: u16,
    local_nominal_count: u16,
    reloc: &PoolRelocationBase,
) -> Result<u16, LoadError> {
    if local_ty == TY_NULL_LITERAL {
        return Ok(TY_NULL_LITERAL);
    }
    let nullable = local_ty & NULLABLE_TYPE_BIT;
    let base = local_ty & !NULLABLE_TYPE_BIT;
    if base < FIRST_NOMINAL_TYPE_ID {
        if !is_valid_builtin_base(base) {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        return Ok(local_ty);
    }
    let local_idx = base - FIRST_NOMINAL_TYPE_ID;
    if local_idx >= local_nominal_count {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let global_base = base
        .checked_add(reloc.type_base)
        .filter(|&v| v < NULLABLE_TYPE_BIT)
        .ok_or(LoadError::QuotaExceededFailClosed)?;
    Ok(global_base | nullable)
}

/// `0x04 ImportedSchemas` sparse imported slot (`24 B` aligned).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportedTokenSlotDesc {
    /// Hash of the imported token’s qualified path.
    pub slot_path_hash: u64,
    /// Expected ABI hash for the slot’s type.
    pub type_abi_hash: u64,
    /// Bundle-local token slot to bind.
    pub local_slot: u16,
    /// Host slot category required by this import.
    pub expected_type_tag: u8,
    /// Reserved import flags, required to be zero.
    pub flags: u8,
    /// Type ID in the importing bundle.
    pub local_type_id: u16,
    /// Padding word required to be zero.
    pub reserved: u16,
}

impl ImportedTokenSlotDesc {
    /// Decodes a 24-byte little-endian `ImportedTokenSlotDesc` entry.
    pub fn decode_24b(raw: &[u8]) -> Result<Self, LoadError> {
        if raw.len() != IMPORTED_TOKEN_SLOT_DESC_LEN {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let r = SafeBytes(raw);
        Ok(Self {
            slot_path_hash: r.u64_le(0).ok_or(LoadError::InvalidHeaderOrDigest)?,
            type_abi_hash: r.u64_le(8).ok_or(LoadError::InvalidHeaderOrDigest)?,
            local_slot: r.u16_le(16).ok_or(LoadError::InvalidHeaderOrDigest)?,
            expected_type_tag: r.u8_at(18).ok_or(LoadError::InvalidHeaderOrDigest)?,
            flags: r.u8_at(19).ok_or(LoadError::InvalidHeaderOrDigest)?,
            local_type_id: r.u16_le(20).ok_or(LoadError::InvalidHeaderOrDigest)?,
            reserved: r.u16_le(22).ok_or(LoadError::InvalidHeaderOrDigest)?,
        })
    }
}

/// Verifies a demand-imported token slot against host schema metadata and local enum ABI hash (`E612` on mismatch).
#[inline]
pub fn verify_imported_token_slot(
    imp: ImportedTokenSlotDesc,
    host_slot_type_tag: u8,
    host_type_abi_hash: u64,
    local_enum_abi_hash: impl Fn(u16) -> Option<u64>,
) -> Result<(), LoadError> {
    if imp.flags != 0 || imp.reserved != 0 || imp.expected_type_tag != host_slot_type_tag {
        return Err(LoadError::TokenAbiMismatch);
    }
    if imp.expected_type_tag == SLOT_TYPE_TAG_KEYED_TABLE {
        if imp.type_abi_hash == 0
            || imp.type_abi_hash != host_type_abi_hash
            || (imp.local_type_id & !NULLABLE_TYPE_BIT) < FIRST_NOMINAL_TYPE_ID
        {
            return Err(LoadError::TokenAbiMismatch);
        }
    } else if imp.expected_type_tag == SLOT_TYPE_TAG_DISCRETE_ENUM {
        if imp.type_abi_hash == 0
            || imp.type_abi_hash != host_type_abi_hash
            || imp.local_type_id < FIRST_NOMINAL_TYPE_ID
            || (imp.local_type_id & NULLABLE_TYPE_BIT) != 0
            || local_enum_abi_hash(imp.local_type_id) != Some(host_type_abi_hash)
        {
            return Err(LoadError::TokenAbiMismatch);
        }
    } else if imp.type_abi_hash != 0
        || (imp.local_type_id & NULLABLE_TYPE_BIT) != 0
        || !is_valid_builtin_base(imp.local_type_id)
    {
        return Err(LoadError::TokenAbiMismatch);
    }
    Ok(())
}

// The two LineHeight alternatives are already tagged by their VM payload.
const fn line_height_member(ty: u16) -> bool {
    matches!(ty, TY_LENGTH_ID | TY_RATIO_SCALE_ID | TY_LINE_HEIGHT_ID)
}

/// Branch type join `(T, T) -> T`, `(T, Null) -> T?`, `(T, T?) -> T?`.
#[inline]
pub const fn merge_branch_types(ta: u16, tb: u16) -> Option<u16> {
    if ta == tb {
        return Some(ta);
    }
    if line_height_member(ta) && line_height_member(tb) {
        return Some(TY_LINE_HEIGHT_ID);
    }
    if ta == TY_NULL_LITERAL && (tb & !NULLABLE_TYPE_BIT) != TY_NULL_BASE_ID {
        return Some(tb | NULLABLE_TYPE_BIT);
    }
    if tb == TY_NULL_LITERAL && (ta & !NULLABLE_TYPE_BIT) != TY_NULL_BASE_ID {
        return Some(ta | NULLABLE_TYPE_BIT);
    }
    if (ta & !NULLABLE_TYPE_BIT) == (tb & !NULLABLE_TYPE_BIT)
        && (ta & !NULLABLE_TYPE_BIT) != TY_NULL_BASE_ID
    {
        return Some(ta | tb);
    }
    None
}

/// Accepts exact types, the two tagged line-height alternatives, and nullable lifts.
#[inline]
pub const fn type_assignable_to_slot(val_ty: u16, slot_ty: u16) -> bool {
    if val_ty == slot_ty || (slot_ty == TY_LINE_HEIGHT_ID && line_height_member(val_ty)) {
        return true;
    }
    if (slot_ty & NULLABLE_TYPE_BIT) != 0 {
        let slot_base = slot_ty & !NULLABLE_TYPE_BIT;
        if val_ty == TY_NULL_LITERAL || val_ty == slot_base {
            return true;
        }
    }
    false
}
