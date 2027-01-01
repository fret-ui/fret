use crate::admission::PoolRelocationBase;
use crate::container::{BundleRole, CALC_POOL_INDEX_MASK};
use crate::error::{LoadError, SafeBytes};

crate::fingerprint::abi_constants! { INK_CONSTANTS;
    pub(crate) const INK_POOL_HEADER_LEN: usize = 16;
    pub(crate) const STATIC_RGBA_LEN: usize = 16;
    const TOKEN_RESERVED_BITS: u32 = 0x3F00_0000;
    const GRADIENT_FLAG_OKLAB: u16 = 1;
    const GRADIENT_MAX_KIND: u8 = crate::GRADIENT_CONIC as u8;
    const MIN_GRADIENT_STOPS: u8 = 2;
    const MAX_GRADIENT_STOPS: usize = 8;
    const IMAGE_MAX_FIT: u8 = 3;
    const IMAGE_MAX_REPEAT: u8 = 3;
    const IMAGE_MAX_SAMPLING: u8 = 1;
    const DYNAMIC_INK_BIT: u32 = 1 << 31;
    const TOKEN_INK_BIT: u32 = 1 << 30;
    const INK_TAG_MASK: u32 = DYNAMIC_INK_BIT | TOKEN_INK_BIT;
    const GRADIENT_INK_BITS: u32 = DYNAMIC_INK_BIT | TOKEN_INK_BIT;
    const GRADIENT_DYNAMIC_BIT: u32 = 1 << 29;
    const GRADIENT_INDEX_MASK: u32 = 0x1FFF_FFFF;
    const INK_INDEX_MASK: u32 = !INK_TAG_MASK;

    /// Reserved top-256 static ink sentinel range (`0x3FFF_FF00..=0x3FFF_FFFF`).
    ///
    /// Relocated static RGBA indices are strictly capped below this prefix so they never collide with
    /// canonical color sentinels (`.inherit`, `.transparent`).
    pub const INK_SENTINEL_PREFIX: u32 = 0x3FFF_FF00;
    /// Canonical `InkSlotId` sentinel for `.inherit` (`G12`).
    pub const INK_SENTINEL_INHERIT: u32 = INK_SENTINEL_PREFIX | 1;
    /// Canonical `InkSlotId` sentinel for `.transparent` (`G12`).
    pub const INK_SENTINEL_TRANSPARENT: u32 = INK_SENTINEL_PREFIX | 2;

    /// Gradient template size in bytes.
    pub const GRADIENT_TEMPLATE_LEN: usize = 80;
    /// Background image template size in bytes.
    pub const BG_IMAGE_TEMPLATE_LEN: usize = 32;
    /// Fixed byte length of a [`RomCornerRadiusSpec`] record (`[mode: u8, pad: [u8; 3], corners: [f32; 4]]`).
    pub const ROM_CORNER_RADIUS_SPEC_LEN: usize = 20;
}

/// Explicit ROM discriminant for paint-domain corner radius derivation (`G12`).
///
/// Discriminants match `fret_core::CornerRadiusMode` byte-for-byte.
#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum RomCornerRadiusMode {
    /// Use the node's own authored physical and logical corner radii.
    #[default]
    Explicit = 0,
    /// Derive each corner concentrically from the enclosing painted box (`radius: .concentric`).
    Concentric = 1,
    /// Copy the enclosing painted box's resolved corners verbatim (`radius: .parent_radius`).
    ParentRadius = 2,
}

impl RomCornerRadiusMode {
    /// Decodes a 1-byte ROM discriminant, deterministically rejecting unknown bytes (`3..=255`).
    #[inline]
    pub const fn decode_u8(raw: u8) -> Result<Self, LoadError> {
        match raw {
            0 => Ok(Self::Explicit),
            1 => Ok(Self::Concentric),
            2 => Ok(Self::ParentRadius),
            _ => Err(LoadError::InvalidHeaderOrDigest),
        }
    }

    /// Encodes this corner radius mode into its canonical 1-byte ROM discriminant.
    #[inline]
    pub const fn encode_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a 32-bit ROM word carrying a [`RomCornerRadiusMode`] in its low byte and zero upper bytes.
    #[inline]
    pub const fn decode_rom_word(raw: u32) -> Result<Self, LoadError> {
        if (raw & !0xFF) != 0 {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        Self::decode_u8((raw & 0xFF) as u8)
    }

    /// Encodes this corner radius mode into a zero-extended 32-bit ROM word.
    #[inline]
    pub const fn encode_rom_word(self) -> u32 {
        self as u32
    }
}

/// Verified 20-byte ROM corner radius specification (`Explicit`, `Concentric`, or `ParentRadius`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RomCornerRadiusSpec {
    /// Explicit finite non-negative corner radii (`[top_left, top_right, bottom_right, bottom_left]`).
    Explicit([f32; 4]),
    /// Concentric derivation (`radius: .concentric`); explicit corner payload MUST be all zero.
    Concentric,
    /// Parent radius copy (`radius: .parent_radius`); explicit corner payload MUST be all zero.
    ParentRadius,
}

impl RomCornerRadiusSpec {
    /// Returns the mode discriminant for this corner radius specification.
    #[inline]
    pub const fn mode(&self) -> RomCornerRadiusMode {
        match self {
            Self::Explicit(_) => RomCornerRadiusMode::Explicit,
            Self::Concentric => RomCornerRadiusMode::Concentric,
            Self::ParentRadius => RomCornerRadiusMode::ParentRadius,
        }
    }

    /// Encodes this specification into its canonical 20-byte little-endian ROM representation.
    pub fn encode(&self) -> Result<[u8; ROM_CORNER_RADIUS_SPEC_LEN], LoadError> {
        let mut out = [0u8; ROM_CORNER_RADIUS_SPEC_LEN];
        out[0] = self.mode().encode_u8();
        if let Self::Explicit(corners) = self {
            for (idx, value) in corners.iter().enumerate() {
                if !value.is_finite() || *value < 0.0 {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
                let start = 4 + idx * 4;
                if let Some(slot) = out.get_mut(start..start + 4) {
                    slot.copy_from_slice(&value.to_bits().to_le_bytes());
                }
            }
        }
        Ok(out)
    }

    /// Decodes and validates a 20-byte ROM corner radius specification.
    ///
    /// Rejects unknown discriminant bytes, non-zero reserved padding, non-finite/negative explicit
    /// corners, and non-zero payload bytes smuggled under `Concentric` or `ParentRadius`.
    pub fn decode(raw: &[u8]) -> Result<Self, LoadError> {
        if raw.len() != ROM_CORNER_RADIUS_SPEC_LEN {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let r = SafeBytes(raw);
        let mode =
            RomCornerRadiusMode::decode_u8(r.u8_at(0).ok_or(LoadError::InvalidHeaderOrDigest)?)?;
        if !r.is_all_zero(1, 4) {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        match mode {
            RomCornerRadiusMode::Explicit => {
                let mut corners = [0.0f32; 4];
                for (idx, slot) in corners.iter_mut().enumerate() {
                    let v = r
                        .f32_le(4 + idx * 4)
                        .ok_or(LoadError::InvalidHeaderOrDigest)?;
                    if !v.is_finite() || v < 0.0 {
                        return Err(LoadError::ModPolicyOrBoundsViolation);
                    }
                    *slot = v;
                }
                Ok(Self::Explicit(corners))
            }
            RomCornerRadiusMode::Concentric => {
                if !r.is_all_zero(4, ROM_CORNER_RADIUS_SPEC_LEN) {
                    return Err(LoadError::InvalidHeaderOrDigest);
                }
                Ok(Self::Concentric)
            }
            RomCornerRadiusMode::ParentRadius => {
                if !r.is_all_zero(4, ROM_CORNER_RADIUS_SPEC_LEN) {
                    return Err(LoadError::InvalidHeaderOrDigest);
                }
                Ok(Self::ParentRadius)
            }
        }
    }
}

/// Explicit ROM color/ink sentinel discriminant (`G12`: `.inherit`, `.transparent`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RomInkSentinel {
    /// Inherit rendered-host foreground/typography ink (`.inherit`).
    Inherit = 1,
    /// Explicit zero-alpha transparent ink sentinel (`.transparent`).
    Transparent = 2,
}

impl RomInkSentinel {
    /// Decodes a 1-byte sentinel discriminant, rejecting `0` and `3..=255`.
    #[inline]
    pub const fn decode_u8(raw: u8) -> Result<Self, LoadError> {
        match raw {
            1 => Ok(Self::Inherit),
            2 => Ok(Self::Transparent),
            _ => Err(LoadError::InvalidHeaderOrDigest),
        }
    }

    /// Encodes this sentinel into its canonical 1-byte discriminant.
    #[inline]
    pub const fn encode_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a 32-bit ROM word carrying a sentinel tag in its low byte and zero upper bytes.
    #[inline]
    pub const fn decode_rom_word(raw: u32) -> Result<Self, LoadError> {
        if (raw & !0xFF) != 0 {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        Self::decode_u8((raw & 0xFF) as u8)
    }

    /// Decodes an [`InkSlotId`] if it lies in the reserved sentinel range (`0x3FFF_FF00..=0x3FFF_FFFF`).
    ///
    /// Returns `Ok(None)` for ordinary non-sentinel slots, `Ok(Some(sentinel))` for canonical
    /// `.inherit` / `.transparent` sentinels, and `Err(InvalidHeaderOrDigest)` for any malformed
    /// code point inside the reserved sentinel range.
    #[inline]
    pub const fn decode_ink_slot(raw: InkSlotId) -> Result<Option<Self>, LoadError> {
        if !raw.is_sentinel_range() {
            return Ok(None);
        }
        match raw.0 {
            INK_SENTINEL_INHERIT => Ok(Some(Self::Inherit)),
            INK_SENTINEL_TRANSPARENT => Ok(Some(Self::Transparent)),
            _ => Err(LoadError::InvalidHeaderOrDigest),
        }
    }
}

/// Validates a premultiplied/linear static RGBA slot (`0x06` / `0x07`).
#[inline]
pub fn verify_static_rgba_slot(
    rgba: [f32; 4],
    role: BundleRole,
    allow_mod_hdr: bool,
) -> Result<(), LoadError> {
    let [r, g, b, a] = rgba;
    if !r.is_finite()
        || !g.is_finite()
        || !b.is_finite()
        || !a.is_finite()
        || r < 0.0
        || g < 0.0
        || b < 0.0
        || !(0.0..=1.0).contains(&a)
    {
        return Err(LoadError::ModPolicyOrBoundsViolation);
    }
    if role == BundleRole::Mod && !allow_mod_hdr && (r > 1.0 || g > 1.0 || b > 1.0) {
        return Err(LoadError::ModPolicyOrBoundsViolation);
    }
    Ok(())
}

/// Four-state 32-bit ink slot handle (`0b00` static RGBA, `0b01` color token, `0b10` dynamic slot, `0b11` gradient with `bit 29` dynamic flag).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InkSlotId(pub u32);

impl InkSlotId {
    /// Canonical `.inherit` ink sentinel handle (`G12`).
    pub const INHERIT: Self = Self(INK_SENTINEL_INHERIT);
    /// Canonical `.transparent` ink sentinel handle (`G12`).
    pub const TRANSPARENT: Self = Self(INK_SENTINEL_TRANSPARENT);

    /// Encodes an inherited or transparent ink as its reserved handle.
    #[inline]
    pub const fn from_sentinel(sentinel: RomInkSentinel) -> Self {
        match sentinel {
            RomInkSentinel::Inherit => Self::INHERIT,
            RomInkSentinel::Transparent => Self::TRANSPARENT,
        }
    }

    /// Whether the handle lies in the reserved static sentinel range.
    #[inline]
    pub const fn is_sentinel_range(self) -> bool {
        (self.0 & INK_TAG_MASK) == 0 && self.0 >= INK_SENTINEL_PREFIX
    }

    /// Recognizes the two assigned sentinel values.
    #[inline]
    pub const fn as_sentinel(self) -> Option<RomInkSentinel> {
        match self.0 {
            INK_SENTINEL_INHERIT => Some(RomInkSentinel::Inherit),
            INK_SENTINEL_TRANSPARENT => Some(RomInkSentinel::Transparent),
            _ => None,
        }
    }

    /// Encodes the low 30 bits as a static color index without bounds checks.
    #[inline]
    pub const fn from_static_rgba(index: u32) -> Self {
        Self(index & INK_INDEX_MASK)
    }

    /// Packs a color schema and slot into a token reference.
    #[inline]
    pub const fn from_token(schema: u8, slot: u16) -> Self {
        Self(TOKEN_INK_BIT | ((schema as u32) << 16) | (slot as u32))
    }

    /// Packs the low 30 bits as a runtime color slot.
    #[inline]
    pub const fn from_dynamic_slot(index: u32) -> Self {
        Self(DYNAMIC_INK_BIT | (index & INK_INDEX_MASK))
    }

    /// Packs a 29-bit gradient index and its dynamic storage flag.
    #[inline]
    pub const fn from_gradient(index: u32, is_dynamic_slot: bool) -> Self {
        let dyn_bit = if is_dynamic_slot {
            GRADIENT_DYNAMIC_BIT
        } else {
            0
        };
        Self(GRADIENT_INK_BITS | dyn_bit | (index & GRADIENT_INDEX_MASK))
    }

    /// Whether the handle addresses a color token.
    #[inline]
    pub const fn is_token(self) -> bool {
        (self.0 & INK_TAG_MASK) == TOKEN_INK_BIT
    }

    /// Whether the tag denotes a dynamic solid color slot.
    #[inline]
    pub const fn is_dynamic(self) -> bool {
        (self.0 & INK_TAG_MASK) == DYNAMIC_INK_BIT
    }

    /// Whether the tag denotes a static or dynamic gradient.
    #[inline]
    pub const fn is_gradient(self) -> bool {
        (self.0 & INK_TAG_MASK) == GRADIENT_INK_BITS
    }

    /// Returns the dynamic flag and 29-bit index for a gradient.
    #[inline]
    pub const fn gradient_slot(self) -> Option<(bool, usize)> {
        if self.is_gradient() {
            Some((
                (self.0 & GRADIENT_DYNAMIC_BIT) != 0,
                (self.0 & GRADIENT_INDEX_MASK) as usize,
            ))
        } else {
            None
        }
    }

    /// Returns the schema and slot for a token reference.
    #[inline]
    pub const fn as_token(self) -> Option<(u8, u16)> {
        if self.is_token() {
            Some((((self.0 >> 16) & 0xFF) as u8, (self.0 & 0xFFFF) as u16))
        } else {
            None
        }
    }

    /// Returns the low 30 bits without interpreting the tag.
    #[inline]
    pub const fn pool_index(self) -> usize {
        (self.0 & INK_INDEX_MASK) as usize
    }
}

/// Verifies and relocates an offline ROM `InkSlotId` (forbids `0b10` dynamic inks, dynamic gradients,
/// malformed sentinels, and nested gradients when `!allow_gradient`; permits `.inherit` and `.transparent`).
pub fn verify_and_relocate_rom_ink(
    raw: InkSlotId,
    allow_gradient: bool,
    local_rgba_len: u32,
    local_gradient_len: u32,
    reloc: &PoolRelocationBase,
    resolve_color_token: impl Fn(u8, u16) -> Option<(u8, u16)>,
) -> Result<InkSlotId, LoadError> {
    verify_and_relocate_rom_ink_with_sentinels(
        raw,
        allow_gradient,
        true,
        local_rgba_len,
        local_gradient_len,
        reloc,
        resolve_color_token,
    )
}

/// Verifies and relocates an offline ROM `InkSlotId` with explicit control over `.inherit` admission.
///
/// - `.transparent` is valid everywhere and passes through without pool relocation.
/// - `.inherit` is accepted iff `allow_inherit == true` (forbidden in gradient stops / bg-image tint).
/// - Malformed code points inside `0x3FFF_FF00..=0x3FFF_FFFF` always fail with `InvalidHeaderOrDigest`.
/// - Relocated static RGBA indices are capped strictly below `INK_SENTINEL_PREFIX`.
pub fn verify_and_relocate_rom_ink_with_sentinels(
    raw: InkSlotId,
    allow_gradient: bool,
    allow_inherit: bool,
    local_rgba_len: u32,
    local_gradient_len: u32,
    reloc: &PoolRelocationBase,
    resolve_color_token: impl Fn(u8, u16) -> Option<(u8, u16)>,
) -> Result<InkSlotId, LoadError> {
    if raw.is_dynamic() {
        return Err(LoadError::ModPolicyOrBoundsViolation);
    }
    if let Some((is_dyn, idx)) = raw.gradient_slot() {
        let idx_u32 = idx as u32;
        if !allow_gradient || is_dyn || idx_u32 >= local_gradient_len {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        let global_idx = reloc
            .static_grad_base
            .checked_add(idx_u32)
            .filter(|&v| v <= GRADIENT_INDEX_MASK)
            .ok_or(LoadError::QuotaExceededFailClosed)?;
        return Ok(InkSlotId::from_gradient(global_idx, false));
    }
    if let Some((local_schema, local_slot)) = raw.as_token() {
        if (raw.0 & TOKEN_RESERVED_BITS) != 0 || local_schema < 2 {
            return Err(LoadError::TokenAbiMismatch);
        }
        let (global_schema, global_slot) = resolve_color_token(local_schema, local_slot)
            .filter(|&(gs, _)| gs >= 2)
            .ok_or(LoadError::TokenAbiMismatch)?;
        return Ok(InkSlotId::from_token(global_schema, global_slot));
    }
    if let Some(sentinel) = RomInkSentinel::decode_ink_slot(raw)? {
        if sentinel == RomInkSentinel::Inherit && !allow_inherit {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        return Ok(InkSlotId::from_sentinel(sentinel));
    }
    let local_idx = raw.pool_index() as u32;
    if local_idx >= local_rgba_len {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let global_idx = reloc
        .static_ink_base
        .checked_add(local_idx)
        .filter(|&v| v < INK_SENTINEL_PREFIX)
        .ok_or(LoadError::QuotaExceededFailClosed)?;
    Ok(InkSlotId::from_static_rgba(global_idx))
}

/// Decoded and relocated `0x07` `GradientTemplateDesc` (`80 B = 5 × 16 B`, `§3.4`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientTemplateDesc {
    pub(crate) kind: u8,
    pub(crate) stop_count: u8,
    pub(crate) flags: u16,
    pub(crate) angle_or_from_rad: f32,
    pub(crate) center_x: f32,
    pub(crate) center_y: f32,
    pub(crate) stops_ink: [InkSlotId; 8],
    pub(crate) stops_pos: [f32; 8],
}

impl GradientTemplateDesc {
    /// Gradient geometry tag in `0..=2`.
    pub const fn kind(&self) -> u8 {
        self.kind
    }

    /// Number of active stops, from two through eight.
    pub const fn stop_count(&self) -> u8 {
        self.stop_count
    }

    /// Interpolation flags with only the Oklab bit available.
    pub const fn flags(&self) -> u16 {
        self.flags
    }

    /// Linear direction or conic starting angle in radians.
    pub const fn angle_or_from_rad(&self) -> f32 {
        self.angle_or_from_rad
    }

    /// Finite horizontal center coordinate.
    pub const fn center_x(&self) -> f32 {
        self.center_x
    }

    /// Finite vertical center coordinate.
    pub const fn center_y(&self) -> f32 {
        self.center_y
    }

    /// Relocated stop colors with unused slots zeroed.
    pub const fn stops_ink(&self) -> [InkSlotId; 8] {
        self.stops_ink
    }

    /// Nondecreasing positions in `0..=1` for active stops.
    pub const fn stops_pos(&self) -> [f32; 8] {
        self.stops_pos
    }

    /// Checks an 80-byte template and resolves its active color references.
    pub fn decode_verify_and_relocate(
        raw: &[u8],
        local_rgba_len: u32,
        reloc: &PoolRelocationBase,
        resolve_color_token: impl Fn(u8, u16) -> Option<(u8, u16)>,
    ) -> Result<Self, LoadError> {
        if raw.len() != GRADIENT_TEMPLATE_LEN {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let r = SafeBytes(raw);
        let kind = r.u8_at(0).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let stop_count = r.u8_at(1).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let flags = r.u16_le(2).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let angle_or_from_rad = r.f32_le(4).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let center_x = r.f32_le(8).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let center_y = r.f32_le(12).ok_or(LoadError::InvalidHeaderOrDigest)?;

        if kind > GRADIENT_MAX_KIND
            || !(MIN_GRADIENT_STOPS..=MAX_GRADIENT_STOPS as u8).contains(&stop_count)
            || (flags & !GRADIENT_FLAG_OKLAB) != 0
            || !angle_or_from_rad.is_finite()
            || !center_x.is_finite()
            || !center_y.is_finite()
        {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }

        let mut stops_ink = [InkSlotId(0); 8];
        let mut stops_pos = [0.0f32; 8];
        let used = stop_count as usize;
        let mut prev_pos = 0.0f32;
        for i in 0..MAX_GRADIENT_STOPS {
            let raw_ink = r
                .u32_le(16 + i * 4)
                .ok_or(LoadError::InvalidHeaderOrDigest)?;
            let raw_pos_bits = r
                .u32_le(48 + i * 4)
                .ok_or(LoadError::InvalidHeaderOrDigest)?;
            if i < used {
                // Gradient stops forbid nested gradients, dynamic inks, and `.inherit` sentinels.
                let ink_slot = stops_ink
                    .get_mut(i)
                    .ok_or(LoadError::InvalidHeaderOrDigest)?;
                *ink_slot = verify_and_relocate_rom_ink_with_sentinels(
                    InkSlotId(raw_ink),
                    false,
                    false,
                    local_rgba_len,
                    0,
                    reloc,
                    &resolve_color_token,
                )?;
                let pos = f32::from_bits(raw_pos_bits);
                if !pos.is_finite() || !(0.0..=1.0).contains(&pos) || (i > 0 && pos < prev_pos) {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
                prev_pos = pos;
                let pos_slot = stops_pos
                    .get_mut(i)
                    .ok_or(LoadError::InvalidHeaderOrDigest)?;
                *pos_slot = pos;
            } else if raw_ink != 0 || raw_pos_bits != 0 {
                return Err(LoadError::InvalidHeaderOrDigest);
            }
        }

        Ok(Self {
            kind,
            stop_count,
            flags,
            angle_or_from_rad,
            center_x,
            center_y,
            stops_ink,
            stops_pos,
        })
    }
}

/// Decoded and relocated `0x07` `BgImageTemplateDesc` (`32 B = 2 × 16 B`, `§3.4`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BgImageTemplateDesc {
    pub(crate) asset_id: u32,
    pub(crate) tint: InkSlotId,
    pub(crate) fit: u8,
    pub(crate) repeat: u8,
    pub(crate) sampling: u8,
    pub(crate) flags: u8,
    pub(crate) slice_top: f32,
    pub(crate) slice_bottom: f32,
    pub(crate) slice_start: f32,
    pub(crate) slice_end: f32,
}

impl BgImageTemplateDesc {
    /// Image index after applying the asset pool base.
    pub const fn asset_id(&self) -> u32 {
        self.asset_id
    }

    /// Relocated ink applied to the image.
    pub const fn tint(&self) -> InkSlotId {
        self.tint
    }

    /// Image fitting mode in `0..=3`.
    pub const fn fit(&self) -> u8 {
        self.fit
    }

    /// Tiling mode in `0..=3`.
    pub const fn repeat(&self) -> u8 {
        self.repeat
    }

    /// Texture filtering mode in `0..=1`.
    pub const fn sampling(&self) -> u8 {
        self.sampling
    }

    /// Reserved image flags, zero in ABI v1.
    pub const fn flags(&self) -> u8 {
        self.flags
    }

    /// Nonnegative top inset for nine-slice scaling.
    pub const fn slice_top(&self) -> f32 {
        self.slice_top
    }

    /// Nonnegative bottom inset for nine-slice scaling.
    pub const fn slice_bottom(&self) -> f32 {
        self.slice_bottom
    }

    /// Nonnegative leading inset for nine-slice scaling.
    pub const fn slice_start(&self) -> f32 {
        self.slice_start
    }

    /// Nonnegative trailing inset for nine-slice scaling.
    pub const fn slice_end(&self) -> f32 {
        self.slice_end
    }

    /// Checks a 32-byte template and relocates its asset and tint.
    pub fn decode_verify_and_relocate(
        raw: &[u8],
        local_asset_len: u32,
        local_rgba_len: u32,
        reloc: &PoolRelocationBase,
        resolve_color_token: impl Fn(u8, u16) -> Option<(u8, u16)>,
    ) -> Result<Self, LoadError> {
        if raw.len() != BG_IMAGE_TEMPLATE_LEN {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let r = SafeBytes(raw);
        let local_asset = r.u32_le(0).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let raw_tint = r.u32_le(4).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let fit = r.u8_at(8).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let repeat = r.u8_at(9).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let sampling = r.u8_at(10).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let flags = r.u8_at(11).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let reserved = r.u32_le(12).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let slice_top = r.f32_le(16).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let slice_bottom = r.f32_le(20).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let slice_start = r.f32_le(24).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let slice_end = r.f32_le(28).ok_or(LoadError::InvalidHeaderOrDigest)?;

        if flags != 0
            || reserved != 0
            || fit > IMAGE_MAX_FIT
            || repeat > IMAGE_MAX_REPEAT
            || sampling > IMAGE_MAX_SAMPLING
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        if local_asset >= local_asset_len {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let asset_id = reloc
            .asset_base
            .checked_add(local_asset)
            .ok_or(LoadError::QuotaExceededFailClosed)?;
        let tint = verify_and_relocate_rom_ink_with_sentinels(
            InkSlotId(raw_tint),
            false,
            false,
            local_rgba_len,
            0,
            reloc,
            resolve_color_token,
        )?;
        if !slice_top.is_finite()
            || !slice_bottom.is_finite()
            || !slice_start.is_finite()
            || !slice_end.is_finite()
            || slice_top < 0.0
            || slice_bottom < 0.0
            || slice_start < 0.0
            || slice_end < 0.0
        {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }

        Ok(Self {
            asset_id,
            tint,
            fit,
            repeat,
            sampling,
            flags,
            slice_top,
            slice_bottom,
            slice_start,
            slice_end,
        })
    }
}

/// Decoded and relocated 64-byte (4 consecutive `RawTokenSlot`) `TextStyle` composite token (`§3.3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextStyleTokenSlots {
    pub(crate) present_mask: u32,
    pub(crate) font_family_id: u32,
    pub(crate) font_weight: u16,
    pub(crate) locale_id: u16,
    pub(crate) font_style: u8,
    pub(crate) font_numeric: u8,
    pub(crate) overflow_wrap: u8,
    pub(crate) font_size_parts: (u32, u32),
    pub(crate) line_height_parts: (u32, u32),
    pub(crate) letter_spacing_parts: (u32, u32),
}

impl TextStyleTokenSlots {
    /// Bits selecting explicit style fields. Absent fields must be zero.
    pub const fn present_mask(&self) -> u32 {
        self.present_mask
    }

    /// Relocated font family index when specified.
    pub const fn font_family_id(&self) -> u32 {
        self.font_family_id
    }

    /// Requested numeric font weight.
    pub const fn font_weight(&self) -> u16 {
        self.font_weight
    }

    /// Resolved locale identifier when specified.
    pub const fn locale_id(&self) -> u16 {
        self.locale_id
    }

    /// Encoded font slant choice.
    pub const fn font_style(&self) -> u8 {
        self.font_style
    }

    /// Numeric glyph style selector.
    pub const fn font_numeric(&self) -> u8 {
        self.font_numeric
    }

    /// Word wrapping policy for overflowing text.
    pub const fn overflow_wrap(&self) -> u8 {
        self.overflow_wrap
    }

    /// Length tag and payload for font size.
    pub const fn font_size_parts(&self) -> (u32, u32) {
        self.font_size_parts
    }

    /// Representation tag for a font-size multiplier in a line-height slot.
    pub const LINE_HEIGHT_TAG_RATIO: u32 = 0;

    /// Unit and relocated payload. A zero unit denotes a font-size multiplier.
    pub const fn line_height_parts(&self) -> (u32, u32) {
        self.line_height_parts
    }

    /// Line-height payload, interpreted according to the representation tag.
    pub const fn line_height_bits(&self) -> u32 {
        self.line_height_parts.1
    }

    /// Length tag and payload for extra glyph spacing.
    pub const fn letter_spacing_parts(&self) -> (u32, u32) {
        self.letter_spacing_parts
    }
}

crate::fingerprint::abi_constants! { TEXT_CONSTANTS;
    /// Text metrics pool header size in bytes.
    pub const TEXT_METRICS_HEADER_LEN: usize = 16;
    /// Byte stride of a metric source descriptor.
    pub const TEXT_METRIC_COLUMN_LEN: usize = 8;
    /// Metric columns per text record.
    pub const TEXT_METRIC_COLUMNS: usize = 10;
    /// Byte stride of a complete text metric record.
    pub const TEXT_METRIC_RECORD_LEN: usize = TEXT_METRIC_COLUMN_LEN * TEXT_METRIC_COLUMNS;
    /// Metric inherited from the parent.
    pub const METRIC_INHERIT: u8 = 0;
    /// Metric supplied as an inline literal.
    pub const METRIC_LITERAL: u8 = 1;
    /// Metric read from a token slot.
    pub const METRIC_TOKEN: u8 = 2;
    /// Metric projected from a text style field.
    pub const METRIC_STYLE_FIELD: u8 = 3;
    const TEXT_STYLE_SLOTS: usize = 4;
    const TEXT_PRESENT_MASK: u32 = 0x01FF;
    const TEXT_RESERVED_MASK: u32 = 0xFF00_0000;
    const TEXT_FAMILY: u32 = 1 << 0;
    const TEXT_SIZE: u32 = 1 << 1;
    const TEXT_WEIGHT: u32 = 1 << 2;
    const TEXT_LINE_HEIGHT: u32 = 1 << 3;
    const TEXT_STYLE: u32 = 1 << 4;
    const TEXT_NUMERIC: u32 = 1 << 5;
    const TEXT_LETTER_SPACING: u32 = 1 << 6;
    const TEXT_LOCALE: u32 = 1 << 7;
    const TEXT_OVERFLOW_WRAP: u32 = 1 << 8;
    /// Length tag for pixels.
    pub const LEN_TAG_PX: u32 = 3;
    /// Length tag for density-independent pixels.
    pub const LEN_TAG_DP: u32 = 4;
    /// Length tag for root font units.
    pub const LEN_TAG_REM: u32 = 5;
    /// Length tag relative to viewport width.
    pub const LEN_TAG_VW: u32 = 11;
    /// Length tag relative to viewport height.
    pub const LEN_TAG_VH: u32 = 12;
    /// Length tag relative to the smaller viewport axis.
    pub const LEN_TAG_VMIN: u32 = 13;
    /// Length tag relative to the larger viewport axis.
    pub const LEN_TAG_VMAX: u32 = 14;
    /// Length tag for a static calculation pool reference.
    pub const LEN_TAG_STATIC_CALC: u32 = 15;
}

#[inline]
fn is_viewport_len_tag(tag: u32) -> bool {
    matches!(tag, LEN_TAG_VW | LEN_TAG_VH | LEN_TAG_VMIN | LEN_TAG_VMAX)
}

#[inline]
fn is_valid_non_percent_len_tag(tag: u32) -> bool {
    matches!(
        tag,
        LEN_TAG_PX | LEN_TAG_DP | LEN_TAG_REM | LEN_TAG_STATIC_CALC
    ) || is_viewport_len_tag(tag)
}

impl TextStyleTokenSlots {
    /// Validates four style slots and resolves font, locale and calculation references.
    #[allow(clippy::too_many_arguments)]
    pub fn decode_verify_and_relocate(
        s: [[u32; 4]; TEXT_STYLE_SLOTS],
        local_font_len: u32,
        local_calc_len: u32,
        reloc: &PoolRelocationBase,
        role: BundleRole,
        resolve_interned_locale: impl Fn(u16) -> Option<u16>,
        calc_flags_of: impl Fn(u32) -> Option<(bool, bool)>,
    ) -> Result<Self, LoadError> {
        if s[3] != [0, 0, 0, 0]
            || s[2][2] != 0
            || s[2][3] != 0
            || (s[0][0] & !TEXT_PRESENT_MASK) != 0
            || (s[0][3] & TEXT_RESERVED_MASK) != 0
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let pm = s[0][0];
        let mut font_family_id = s[0][1];
        let font_weight = (s[0][2] & 0xFFFF) as u16;
        let mut locale_id = (s[0][2] >> 16) as u16;
        let font_style = (s[0][3] & 0xFF) as u8;
        let font_numeric = ((s[0][3] >> 8) & 0xFF) as u8;
        let overflow_wrap = ((s[0][3] >> 16) & 0xFF) as u8;

        if ((pm & TEXT_FAMILY) == 0 && font_family_id != 0)
            || ((pm & TEXT_SIZE) == 0 && (s[1][0] != 0 || s[1][1] != 0))
            || ((pm & TEXT_WEIGHT) == 0 && font_weight != 0)
            || ((pm & TEXT_LINE_HEIGHT) == 0 && (s[1][2] != 0 || s[1][3] != 0))
            || ((pm & TEXT_STYLE) == 0 && font_style != 0)
            || ((pm & TEXT_NUMERIC) == 0 && font_numeric != 0)
            || ((pm & TEXT_LETTER_SPACING) == 0 && (s[2][0] != 0 || s[2][1] != 0))
            || ((pm & TEXT_LOCALE) == 0 && locale_id != 0)
            || ((pm & TEXT_OVERFLOW_WRAP) == 0 && overflow_wrap != 0)
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        if font_style > 1 || font_numeric > 1 || overflow_wrap > 1 {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        if (pm & TEXT_FAMILY) != 0 {
            if font_family_id >= local_font_len {
                return Err(LoadError::InvalidHeaderOrDigest);
            }
            font_family_id = reloc
                .font_base
                .checked_add(font_family_id)
                .ok_or(LoadError::QuotaExceededFailClosed)?;
        }

        let verify_length = |(tag, raw): (u32, u32), metric: crate::schema::BuiltinProp| {
            if !is_valid_non_percent_len_tag(tag)
                || (role == BundleRole::Mod && is_viewport_len_tag(tag))
            {
                return Err(LoadError::ModPolicyOrBoundsViolation);
            }
            if tag == LEN_TAG_STATIC_CALC {
                let (has_pct, has_vp) = (raw < local_calc_len)
                    .then(|| calc_flags_of(raw))
                    .flatten()
                    .ok_or(LoadError::ModPolicyOrBoundsViolation)?;
                if has_pct || (role == BundleRole::Mod && has_vp) {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
                let global_calc = reloc
                    .calc_base
                    .checked_add(raw)
                    .filter(|&v| v <= CALC_POOL_INDEX_MASK)
                    .ok_or(LoadError::QuotaExceededFailClosed)?;
                Ok((tag, global_calc))
            } else {
                let v = f32::from_bits(raw);
                if !v.is_finite() || v <= 0.0 {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
                if role == BundleRole::Mod
                    && !match metric {
                        crate::schema::BuiltinProp::LineHeight => {
                            crate::mod_line_height_pixels([(tag, v)]).is_some()
                        }
                        crate::schema::BuiltinProp::FontSize => match tag {
                            LEN_TAG_DP | LEN_TAG_PX => (8.0..=64.0).contains(&v),
                            LEN_TAG_REM => (0.5..=4.0).contains(&v),
                            _ => false,
                        },
                        _ => false,
                    }
                {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
                Ok((tag, raw))
            }
        };
        let mut font_size_parts = (s[1][0], s[1][1]);
        if pm & TEXT_SIZE != 0 {
            font_size_parts = verify_length(font_size_parts, crate::schema::BuiltinProp::FontSize)?;
        }
        if (pm & TEXT_WEIGHT) != 0 && !(1..=1000).contains(&font_weight) {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        let mut line_height_parts = (s[1][3], s[1][2]);
        if line_height_parts.0 != Self::LINE_HEIGHT_TAG_RATIO {
            line_height_parts =
                verify_length(line_height_parts, crate::schema::BuiltinProp::LineHeight)?;
        } else if (pm & TEXT_LINE_HEIGHT) != 0 {
            let lh = f32::from_bits(s[1][2]);
            if !lh.is_finite()
                || lh <= 0.0
                || (role == BundleRole::Mod && !(0.8..=3.0).contains(&lh))
            {
                return Err(LoadError::ModPolicyOrBoundsViolation);
            }
        }

        let mut letter_spacing_parts = (s[2][0], s[2][1]);
        if (pm & TEXT_LETTER_SPACING) != 0 {
            let (tag, raw) = letter_spacing_parts;
            if !is_valid_non_percent_len_tag(tag)
                || (role == BundleRole::Mod && is_viewport_len_tag(tag))
            {
                return Err(LoadError::ModPolicyOrBoundsViolation);
            }
            if tag == LEN_TAG_STATIC_CALC {
                let (has_pct, has_vp) = (raw < local_calc_len)
                    .then(|| calc_flags_of(raw))
                    .flatten()
                    .ok_or(LoadError::ModPolicyOrBoundsViolation)?;
                if has_pct || (role == BundleRole::Mod && has_vp) {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
                let global_calc = reloc
                    .calc_base
                    .checked_add(raw)
                    .filter(|&v| v <= CALC_POOL_INDEX_MASK)
                    .ok_or(LoadError::QuotaExceededFailClosed)?;
                letter_spacing_parts = (tag, global_calc);
            } else {
                let v = f32::from_bits(raw);
                if !v.is_finite() {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
                if role == BundleRole::Mod
                    && (((tag == LEN_TAG_DP || tag == LEN_TAG_PX) && v.abs() > 8.0)
                        || (tag == LEN_TAG_REM && !(-0.1..=0.5).contains(&v)))
                {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
            }
        }
        if (pm & TEXT_LOCALE) != 0 {
            locale_id =
                resolve_interned_locale(locale_id).ok_or(LoadError::InvalidHeaderOrDigest)?;
        }

        Ok(Self {
            present_mask: pm,
            font_family_id,
            font_weight,
            locale_id,
            font_style,
            font_numeric,
            overflow_wrap,
            font_size_parts,
            line_height_parts,
            letter_spacing_parts,
        })
    }
}

#[test]
fn line_height_length_tags_and_mod_limits() {
    let decode = |tag, bits, role, flags| {
        let slots = [
            [TEXT_LINE_HEIGHT, 0, 0, 0],
            [0, 0, bits, tag],
            [0; 4],
            [0; 4],
        ];
        let reloc = PoolRelocationBase {
            calc_base: 7,
            ..Default::default()
        };
        TextStyleTokenSlots::decode_verify_and_relocate(slots, 0, 2, &reloc, role, Some, |_| {
            Some(flags)
        })
    };
    let flags = (false, false);
    for (tag, n) in [
        (0, 1.4f32),
        (LEN_TAG_PX, 20.),
        (LEN_TAG_DP, 192.),
        (LEN_TAG_REM, 12.),
    ] {
        assert_eq!(
            decode(tag, n.to_bits(), BundleRole::Mod, flags).map(|s| s.line_height_parts()),
            Ok((tag, n.to_bits()))
        );
    }
    for (tag, n) in [
        (LEN_TAG_DP, 7.9f32),
        (LEN_TAG_PX, 193.),
        (LEN_TAG_REM, 12.1),
        (LEN_TAG_VW, 10.),
        (LEN_TAG_DP, f32::NAN),
    ] {
        assert_eq!(
            decode(tag, n.to_bits(), BundleRole::Mod, flags),
            Err(LoadError::ModPolicyOrBoundsViolation)
        );
    }
    assert_eq!(
        decode(LEN_TAG_STATIC_CALC, 1, BundleRole::Mod, flags).map(|s| s.line_height_parts()),
        Ok((LEN_TAG_STATIC_CALC, 8))
    );
    for flags in [(true, false), (false, true)] {
        assert!(decode(LEN_TAG_STATIC_CALC, 1, BundleRole::Mod, flags).is_err());
    }
    assert!(decode(LEN_TAG_STATIC_CALC, 2, BundleRole::App, flags).is_err());
}
