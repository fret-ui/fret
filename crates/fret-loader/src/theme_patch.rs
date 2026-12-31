//! Pure-static deduplicated `@theme(patch: { ... })` tables (`G14`).

use crate::admission::AdmissionLimits;
use crate::container::BundleRole;
use crate::error::{LoadError, SafeBytes};
use crate::ink_and_text::{
    InkSlotId, LEN_TAG_DP, LEN_TAG_PX, LEN_TAG_REM, RomInkSentinel, verify_static_rgba_slot,
};

crate::fingerprint::abi_constants! { THEME_PATCH_CONSTANTS;
    /// Byte length of the `0x11 ThemePatchTable` section header.
    pub const THEME_PATCH_HEADER_LEN: usize = 16;
    /// Byte length of one deduplicated `ThemePatchContextDesc` row.
    pub const THEME_PATCH_CONTEXT_LEN: usize = 24;
    /// Byte length of one static `ThemePatchEntryDesc` row.
    pub const THEME_PATCH_ENTRY_LEN: usize = 24;

    /// Theme diff bit: patch alters paint-domain tokens.
    pub const THEME_PATCH_DIFF_PAINT: u8 = 1 << 0;
    /// Theme diff bit: patch alters text-metrics tokens.
    pub const THEME_PATCH_DIFF_METRICS: u8 = 1 << 1;
    /// Theme diff bit: patch alters layout-domain tokens.
    pub const THEME_PATCH_DIFF_LAYOUT: u8 = 1 << 2;
    const THEME_PATCH_DIFF_ALL: u8 =
        THEME_PATCH_DIFF_PAINT | THEME_PATCH_DIFF_METRICS | THEME_PATCH_DIFF_LAYOUT;

    /// Theme patch context flag: patch activates `@high_contrast`.
    pub const THEME_PATCH_FLAG_HIGH_CONTRAST: u8 = 1 << 0;
    const THEME_PATCH_VALID_FLAGS: u8 = THEME_PATCH_FLAG_HIGH_CONTRAST;

    /// Maximum valid `SlotTypeTag` (`0 = Color` through `12 = TextStyle`).
    const MAX_SLOT_TYPE_TAG: u8 = 12;
    const SLOT_TAG_COLOR: u8 = 0;
    const SLOT_TAG_LENGTH: u8 = 1;
    const SLOT_TAG_NUMBER: u8 = 2;
    const SLOT_TAG_INT: u8 = 3;
    const SLOT_TAG_RATIO: u8 = 4;
    const SLOT_TAG_RATIO_SCALE: u8 = 5;
    const SLOT_TAG_ANGLE: u8 = 6;
    const SLOT_TAG_DURATION: u8 = 7;
    const SLOT_TAG_BOOL: u8 = 8;
    const SLOT_TAG_STRING: u8 = 9;
    const SLOT_TAG_ASSET: u8 = 10;
    const SLOT_TAG_DISCRETE_ENUM: u8 = crate::SLOT_TYPE_TAG_DISCRETE_ENUM;
    const SLOT_TAG_TEXT_STYLE: u8 = 12;
    const LEN_TAG_PERCENT: u32 = 6;
}

/// Verified entry counts from `0x07 InkAndGradient` used to bounds-check `StaticInkSlot` patch values (`P1-5`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct InkPoolCounts {
    static_ink_count: u32,
    static_grad_count: u32,
}

impl InkPoolCounts {
    /// Creates an [`InkPoolCounts`] bound from verified `0x07 InkAndGradient` header counts.
    #[inline]
    pub const fn new(static_ink_count: u32, static_grad_count: u32) -> Self {
        Self {
            static_ink_count,
            static_grad_count,
        }
    }

    /// Returns the upper bound for static RGBA indices.
    #[inline]
    pub const fn static_ink_count(self) -> u32 {
        self.static_ink_count
    }

    /// Returns the upper bound for static gradient indices.
    #[inline]
    pub const fn static_grad_count(self) -> u32 {
        self.static_grad_count
    }
}

/// Stable deduplicated theme context handle (`0 = base theme`, `1..=N = patch table entry N - 1`).
#[repr(transparent)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ThemeContextId(u16);

impl ThemeContextId {
    /// Base unpatched theme context (`0`).
    pub const BASE: Self = Self(0);

    /// Wraps a raw 16-bit context identifier (`0 = BASE`, `1..=N = patch table entry`).
    #[inline]
    pub const fn new(id: u16) -> Self {
        Self(id)
    }

    /// Returns the raw 16-bit context identifier.
    #[inline]
    pub const fn raw(self) -> u16 {
        self.0
    }

    /// Alias for [`Self::raw`].
    #[inline]
    pub const fn get(self) -> u16 {
        self.0
    }

    /// Whether this handle selects the unpatched theme.
    #[inline]
    pub const fn is_base(self) -> bool {
        self.0 == 0
    }

    /// Returns the 0-based index into `ThemePatchTable` for non-base patched contexts.
    #[inline]
    pub const fn patch_index(self) -> Option<usize> {
        match self.0.checked_sub(1) {
            Some(idx) => Some(idx as usize),
            None => None,
        }
    }
}

/// Closed pure-static value kind for `@theme(patch: { ... })` entries.
///
/// Dynamic expressions, `extern`, `state`, `$view`, and `$env` references are strictly forbidden.
#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ThemePatchValueKind {
    /// Inline compile-time constant scalar or RGBA color (`RawTokenSlot`).
    #[default]
    ConstScalar = 0,
    /// Static reference to a user-defined token slot `(schema_id >= 2, slot_id)`.
    StaticUserTokenRef = 1,
    /// Static offline `InkSlotId` (static RGBA, user color token `schema >= 2`, static gradient,
    /// or `.inherit`/`.transparent` sentinel; dynamic inks/gradients forbidden).
    StaticInkSlot = 2,
}

impl ThemePatchValueKind {
    /// Decodes a static value representation, rejecting unknown tags.
    #[inline]
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::ConstScalar),
            1 => Some(Self::StaticUserTokenRef),
            2 => Some(Self::StaticInkSlot),
            _ => None,
        }
    }
}

/// Decoded 24-byte deduplicated `@theme(patch:)` context descriptor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ThemePatchContextDesc {
    /// Hash of the canonical patch used for deduplication.
    pub canonical_hash: u64,
    /// First row in the shared override entry table.
    pub entry_offset: u32,
    /// Number of contiguous overrides in this context.
    pub entry_count: u16,
    /// Token schema targeted by the patch.
    pub schema_id: u16,
    /// Affected paint, text metric and layout domains.
    pub diff_mask: u8,
    /// Context options including high contrast.
    pub flags: u8,
    /// One-based handle for this patched context.
    pub context_id: ThemeContextId,
}

/// Decoded 24-byte pure-static `@theme(patch:)` override entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ThemePatchEntryDesc {
    /// Slot to override in the context’s schema.
    pub target_slot: u16,
    /// Expected ABI type of the target slot.
    pub slot_type_tag: u8,
    /// Encoding used to interpret the payload.
    pub value_kind: ThemePatchValueKind,
    /// Four value words interpreted according to the encoding.
    pub payload: [u32; 4],
}

/// Zero-copy verified view over `SectionKind::ThemePatchTable` (`0x11`, App only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedThemePatchTable<'a> {
    context_count: u32,
    total_entry_count: u32,
    context_bytes: &'a [u8],
    entry_bytes: &'a [u8],
}

impl<'a> VerifiedThemePatchTable<'a> {
    /// Returns the number of distinct patched contexts.
    #[inline]
    pub const fn context_count(&self) -> u32 {
        self.context_count
    }

    /// Returns the override row count across all patches.
    #[inline]
    pub const fn total_entry_count(&self) -> u32 {
        self.total_entry_count
    }

    /// Decodes a patched context by zero-based table index.
    pub fn context(&self, idx: usize) -> Option<ThemePatchContextDesc> {
        let off = idx.checked_mul(THEME_PATCH_CONTEXT_LEN)?;
        let raw = SafeBytes(self.context_bytes).slice(off, THEME_PATCH_CONTEXT_LEN)?;
        let r = SafeBytes(raw);
        Some(ThemePatchContextDesc {
            canonical_hash: r.u64_le(0)?,
            entry_offset: r.u32_le(8)?,
            entry_count: r.u16_le(12)?,
            schema_id: r.u16_le(14)?,
            diff_mask: r.u8_at(16)?,
            flags: r.u8_at(17)?,
            context_id: ThemeContextId(r.u16_le(18)?),
        })
    }

    /// Resolves a non-base handle to its patch descriptor.
    pub fn context_by_id(&self, id: ThemeContextId) -> Option<ThemePatchContextDesc> {
        self.context(id.patch_index()?)
    }

    /// Decodes an override by absolute row index in the shared table.
    pub fn entry(&self, idx: usize) -> Option<ThemePatchEntryDesc> {
        let off = idx.checked_mul(THEME_PATCH_ENTRY_LEN)?;
        let raw = SafeBytes(self.entry_bytes).slice(off, THEME_PATCH_ENTRY_LEN)?;
        let r = SafeBytes(raw);
        Some(ThemePatchEntryDesc {
            target_slot: r.u16_le(0)?,
            slot_type_tag: r.u8_at(2)?,
            value_kind: ThemePatchValueKind::from_u8(r.u8_at(3)?)?,
            payload: [r.u32_le(8)?, r.u32_le(12)?, r.u32_le(16)?, r.u32_le(20)?],
        })
    }
}

/// Verifies `SectionKind::ThemePatchTable` (`0x11`) with empty `0x07` ink pool bounds (fail-closed
/// for static RGBA/gradient pool indices while still admitting color tokens and `.inherit`/`.transparent`
/// sentinels). Use [`verify_theme_patch_table_with_ink_bounds`] when `0x07 InkAndGradient` is present.
pub fn verify_theme_patch_table<'a>(
    sec: &'a [u8],
    expected_contexts: u32,
    role: BundleRole,
    allow_hdr: bool,
    limits: &AdmissionLimits,
) -> Result<VerifiedThemePatchTable<'a>, LoadError> {
    verify_theme_patch_table_with_ink_bounds(
        sec,
        expected_contexts,
        role,
        allow_hdr,
        InkPoolCounts::default(),
        limits,
    )
}

/// Verifies `SectionKind::ThemePatchTable` (`0x11`) against verified `0x07 InkAndGradient` bounds:
/// - Rejects `BundleRole::Mod` unconditionally (`E610`).
/// - Enforces `AdmissionLimits` caps on contexts, total entries, and per-context entries (`W603`).
/// - Enforces strict canonical-hash deduplication, 4-slot physical stride for `TextStyle` (`P1-4`),
///   and zero-orphan compact entry slices.
/// - Enforces pure-static right-hand sides only: rejects dynamic value kinds, `$view`/`$env`
///   schemas (`< 2`), dynamic or out-of-bounds `0x07` inks/gradients, viewport units, malformed
///   sentinels, out-of-domain scalar values, and `NaN`/Inf.
pub fn verify_theme_patch_table_with_ink_bounds<'a>(
    sec: &'a [u8],
    expected_contexts: u32,
    role: BundleRole,
    allow_hdr: bool,
    ink_bounds: InkPoolCounts,
    limits: &AdmissionLimits,
) -> Result<VerifiedThemePatchTable<'a>, LoadError> {
    if role == BundleRole::Mod {
        return Err(LoadError::ModForbiddenBinarySection);
    }
    if sec.len() < THEME_PATCH_HEADER_LEN {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let r = SafeBytes(sec);
    let context_count = r.u32_le(0).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let total_entry_count = r.u32_le(4).ok_or(LoadError::InvalidHeaderOrDigest)?;
    if context_count != expected_contexts || !r.is_all_zero(8, THEME_PATCH_HEADER_LEN) {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    if context_count > limits.max_theme_patch_contexts
        || total_entry_count > limits.max_theme_patch_entries
        || context_count > u32::from(u16::MAX)
    {
        return Err(LoadError::QuotaExceededFailClosed);
    }

    let context_len = (context_count as usize)
        .checked_mul(THEME_PATCH_CONTEXT_LEN)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    let entry_len = (total_entry_count as usize)
        .checked_mul(THEME_PATCH_ENTRY_LEN)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    let total_len = THEME_PATCH_HEADER_LEN
        .checked_add(context_len)
        .and_then(|v| v.checked_add(entry_len))
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    if total_len != sec.len() {
        return Err(LoadError::InvalidHeaderOrDigest);
    }

    let context_bytes = r
        .slice(THEME_PATCH_HEADER_LEN, context_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    let entry_bytes = r
        .slice(THEME_PATCH_HEADER_LEN + context_len, entry_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;

    let mut prev_hash: Option<u64> = None;
    let mut entry_cursor: u32 = 0;

    for (idx, ctx_raw) in context_bytes
        .as_chunks::<THEME_PATCH_CONTEXT_LEN>()
        .0
        .iter()
        .enumerate()
    {
        let cr = SafeBytes(ctx_raw);
        let canonical_hash = cr.u64_le(0).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let entry_offset = cr.u32_le(8).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let entry_count = cr.u16_le(12).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let schema_id = cr.u16_le(14).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let diff_mask = cr.u8_at(16).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let flags = cr.u8_at(17).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let context_id = cr.u16_le(18).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let reserved = cr.u32_le(20).ok_or(LoadError::InvalidHeaderOrDigest)?;

        // Enforce link-time deduplication via strictly ascending non-zero canonical hashes.
        if canonical_hash == 0
            || prev_hash.is_some_and(|prev| canonical_hash <= prev)
            || entry_offset != entry_cursor
            || entry_count == 0
            || reserved != 0
            || diff_mask == 0
            || (diff_mask & !THEME_PATCH_DIFF_ALL) != 0
            || (flags & !THEME_PATCH_VALID_FLAGS) != 0
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        if entry_count > limits.max_entries_per_theme_patch {
            return Err(LoadError::QuotaExceededFailClosed);
        }
        // Only user token schemas (2..=255) may be patched; $view (0) and $env (1) are forbidden.
        if !(2..=255).contains(&schema_id) {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        let expected_ctx_id =
            u16::try_from(idx + 1).map_err(|_| LoadError::QuotaExceededFailClosed)?;
        if context_id != expected_ctx_id {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        prev_hash = Some(canonical_hash);

        let end = entry_cursor
            .checked_add(u32::from(entry_count))
            .filter(|&e| e <= total_entry_count)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;

        let mut next_min_slot: u32 = 0;
        for e_idx in entry_cursor..end {
            let e_off = (e_idx as usize)
                .checked_mul(THEME_PATCH_ENTRY_LEN)
                .ok_or(LoadError::InvalidHeaderOrDigest)?;
            let er = SafeBytes(
                SafeBytes(entry_bytes)
                    .slice(e_off, THEME_PATCH_ENTRY_LEN)
                    .ok_or(LoadError::InvalidHeaderOrDigest)?,
            );
            let target_slot = er.u16_le(0).ok_or(LoadError::InvalidHeaderOrDigest)?;
            let slot_type_tag = er.u8_at(2).ok_or(LoadError::InvalidHeaderOrDigest)?;
            let value_kind_raw = er.u8_at(3).ok_or(LoadError::InvalidHeaderOrDigest)?;
            let reserved_flags = er.u32_le(4).ok_or(LoadError::InvalidHeaderOrDigest)?;
            let payload = [
                er.u32_le(8).ok_or(LoadError::InvalidHeaderOrDigest)?,
                er.u32_le(12).ok_or(LoadError::InvalidHeaderOrDigest)?,
                er.u32_le(16).ok_or(LoadError::InvalidHeaderOrDigest)?,
                er.u32_le(20).ok_or(LoadError::InvalidHeaderOrDigest)?,
            ];

            let slot_u32 = u32::from(target_slot);
            let stride = if slot_type_tag == SLOT_TAG_TEXT_STYLE {
                4u32
            } else {
                1u32
            };
            let slot_end = slot_u32
                .checked_add(stride)
                .filter(|&end_slot| end_slot <= u32::from(u16::MAX) + 1)
                .ok_or(LoadError::InvalidHeaderOrDigest)?;
            if slot_u32 < next_min_slot || slot_type_tag > MAX_SLOT_TYPE_TAG || reserved_flags != 0
            {
                return Err(LoadError::InvalidHeaderOrDigest);
            }
            next_min_slot = slot_end;

            // Any non-static value kind (dynamic expr/extern/state/etc.) is rejected deterministically.
            let value_kind = ThemePatchValueKind::from_u8(value_kind_raw)
                .ok_or(LoadError::ModPolicyOrBoundsViolation)?;
            verify_static_patch_payload(
                slot_type_tag,
                value_kind,
                payload,
                role,
                allow_hdr,
                ink_bounds,
            )?;
        }

        entry_cursor = end;
    }

    if entry_cursor != total_entry_count {
        return Err(LoadError::InvalidHeaderOrDigest);
    }

    Ok(VerifiedThemePatchTable {
        context_count,
        total_entry_count,
        context_bytes,
        entry_bytes,
    })
}

fn verify_static_patch_payload(
    slot_type_tag: u8,
    value_kind: ThemePatchValueKind,
    payload: [u32; 4],
    role: BundleRole,
    allow_hdr: bool,
    ink_bounds: InkPoolCounts,
) -> Result<(), LoadError> {
    match value_kind {
        ThemePatchValueKind::ConstScalar => {
            if slot_type_tag == SLOT_TAG_TEXT_STYLE {
                // TextStyle occupies 64 B (4 slots) and cannot be inlined as a 16 B scalar;
                // patch TextStyle via StaticUserTokenRef.
                return Err(LoadError::InvalidHeaderOrDigest);
            }
            match slot_type_tag {
                SLOT_TAG_COLOR => {
                    verify_static_rgba_slot(payload.map(f32::from_bits), role, allow_hdr)?;
                }
                SLOT_TAG_LENGTH => {
                    if payload[2] != 0 || payload[3] != 0 {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    }
                    let magnitude = f32::from_bits(payload[0]);
                    let unit_tag = payload[1];
                    // Pure-static @theme(patch:) forbids viewport-relative ($view) length units.
                    if !magnitude.is_finite()
                        || !matches!(
                            unit_tag,
                            LEN_TAG_PX | LEN_TAG_DP | LEN_TAG_REM | LEN_TAG_PERCENT
                        )
                    {
                        return Err(LoadError::ModPolicyOrBoundsViolation);
                    }
                }
                SLOT_TAG_NUMBER | SLOT_TAG_ANGLE => {
                    if payload[2] != 0 || payload[3] != 0 {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    }
                    let bits = u64::from(payload[0]) | (u64::from(payload[1]) << 32);
                    if !f64::from_bits(bits).is_finite() {
                        return Err(LoadError::ModPolicyOrBoundsViolation);
                    }
                }
                SLOT_TAG_RATIO => {
                    if payload[2] != 0 || payload[3] != 0 {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    }
                    let value =
                        f64::from_bits(u64::from(payload[0]) | (u64::from(payload[1]) << 32));
                    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                        return Err(LoadError::ModPolicyOrBoundsViolation);
                    }
                }
                SLOT_TAG_RATIO_SCALE => {
                    if payload[2] != 0 || payload[3] != 0 {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    }
                    let value =
                        f64::from_bits(u64::from(payload[0]) | (u64::from(payload[1]) << 32));
                    if !value.is_finite() || value <= 0.0 {
                        return Err(LoadError::ModPolicyOrBoundsViolation);
                    }
                }
                SLOT_TAG_DURATION => {
                    if payload[2] != 0 || payload[3] != 0 {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    }
                    let value =
                        f64::from_bits(u64::from(payload[0]) | (u64::from(payload[1]) << 32));
                    if !value.is_finite() || value < 0.0 {
                        return Err(LoadError::ModPolicyOrBoundsViolation);
                    }
                }
                SLOT_TAG_INT => {
                    if payload[2] != 0 || payload[3] != 0 {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    }
                }
                SLOT_TAG_BOOL => {
                    if payload[0] > 1 || payload[1] != 0 || payload[2] != 0 || payload[3] != 0 {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    }
                }
                SLOT_TAG_STRING | SLOT_TAG_ASSET => {
                    if payload[1] != 0 || payload[2] != 0 || payload[3] != 0 {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    }
                }
                SLOT_TAG_DISCRETE_ENUM => {
                    if payload[0] > u32::from(u16::MAX)
                        || payload[1] != 0
                        || payload[2] != 0
                        || payload[3] != 0
                    {
                        return Err(LoadError::InvalidHeaderOrDigest);
                    }
                }
                _ => return Err(LoadError::InvalidHeaderOrDigest),
            }
            Ok(())
        }
        ThemePatchValueKind::StaticUserTokenRef => {
            if payload[1] != 0 || payload[2] != 0 || payload[3] != 0 {
                return Err(LoadError::InvalidHeaderOrDigest);
            }
            let src_schema_id = (payload[0] & 0xFFFF) as u16;
            // Strictly forbid $view (0) and $env (1) inside pure-static @theme(patch:).
            if !(2..=255).contains(&src_schema_id) {
                return Err(LoadError::ModPolicyOrBoundsViolation);
            }
            Ok(())
        }
        ThemePatchValueKind::StaticInkSlot => {
            if slot_type_tag != SLOT_TAG_COLOR
                || payload[1] != 0
                || payload[2] != 0
                || payload[3] != 0
            {
                return Err(LoadError::InvalidHeaderOrDigest);
            }
            let ink = InkSlotId(payload[0]);
            if ink.is_dynamic() {
                return Err(LoadError::ModPolicyOrBoundsViolation);
            }
            if let Some((is_dyn, idx)) = ink.gradient_slot() {
                if is_dyn {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
                if (idx as u32) >= ink_bounds.static_grad_count() {
                    return Err(LoadError::InvalidHeaderOrDigest);
                }
                return Ok(());
            }
            if let Some((schema, _)) = ink.as_token() {
                if (ink.0 & 0x3F00_0000) != 0 || schema < 2 {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
                return Ok(());
            }
            if ink.is_sentinel_range() {
                // Reject malformed sentinels; permit only canonical Inherit / Transparent.
                RomInkSentinel::decode_ink_slot(ink)?;
                return Ok(());
            }
            if (ink.pool_index() as u32) >= ink_bounds.static_ink_count() {
                return Err(LoadError::InvalidHeaderOrDigest);
            }
            Ok(())
        }
    }
}
