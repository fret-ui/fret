use crate::container::{BundleRole, STATIC_ADMISSION_LEN};
use crate::error::{LoadError, SafeBytes};
use crate::rom_abi::PseudoStateMask;

/// Hard ABI v1 ceiling on discrete skin variant cardinality per LUT (`G13`).
pub const MAX_SKIN_LUT_VARIANTS: u16 = 64;
/// Hard ABI v1 ceiling on post-specialization LUT entries per skin/component (`G13`).
pub const MAX_SKIN_LUT_ENTRIES: u16 = 512;
/// Default cap on verified `WireAttachment` rows in `0x0F ControllerWireTable`.
pub const DEFAULT_MAX_WIRE_ATTACHMENTS: u32 = 16_384;
/// Default cap on sparse verified wire edges in `0x0F ControllerWireTable`.
pub const DEFAULT_MAX_WIRE_SPARSE_EDGES: u32 = 4_096;
/// Default limit on roles across nominal controller protocols.
pub const DEFAULT_MAX_CUSTOM_WIRE_ROLES: u32 = 16_384;
/// Default limit on nominal controller protocols.
pub const DEFAULT_MAX_CUSTOM_WIRE_PROTOCOLS: u32 = 1_024;
/// Default cap on bounded `state_scope` declarations in `0x10 StateScopeTable`.
pub const DEFAULT_MAX_STATE_SCOPES: u16 = 1_024;
/// Default cap on `state_scope` consumer bindings in `0x10 StateScopeTable`.
pub const DEFAULT_MAX_STATE_SCOPE_BINDINGS: u32 = 16_384;
/// Default cap on deduplicated `@theme(patch:)` contexts in `0x11 ThemePatchTable`.
pub const DEFAULT_MAX_THEME_PATCH_CONTEXTS: u32 = 1_024;
/// Default cap on total static `@theme(patch:)` entries across all contexts.
pub const DEFAULT_MAX_THEME_PATCH_ENTRIES: u32 = 8_192;
/// Default cap on static entries inside one `@theme(patch:)` context.
pub const DEFAULT_MAX_ENTRIES_PER_THEME_PATCH: u16 = 256;

/// Typed structural table and LUT admission budgets (`G07`, `G10`, `G13`, `G14`).
///
/// Hard ABI v1 ceilings (`MAX_SKIN_LUT_VARIANTS = 64`, `MAX_SKIN_LUT_ENTRIES = 512`) are always
/// clamped by [`Self::effective_skin_lut_variants`] and [`Self::effective_skin_lut_entries`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AdmissionLimits {
    /// Requested variants per skin lookup table, capped at 64.
    pub max_skin_lut_variants: u16,
    /// Requested entries per skin lookup table, capped at 512.
    pub max_skin_lut_entries: u16,
    /// Maximum controller role attachments in the wire table.
    pub max_wire_attachments: u32,
    /// Maximum explicit relationships between controller roles.
    pub max_wire_sparse_edges: u32,
    /// Maximum number of roles across nominal controller protocols.
    pub max_custom_wire_roles: u32,
    /// Maximum number of nominal controller protocols.
    pub max_custom_wire_protocols: u32,
    /// Maximum named state providers in the scope table.
    pub max_state_scopes: u16,
    /// Maximum consumer references to state scopes.
    pub max_state_scope_bindings: u32,
    /// Maximum distinct static theme patches.
    pub max_theme_patch_contexts: u32,
    /// Maximum override rows across all theme contexts.
    pub max_theme_patch_entries: u32,
    /// Maximum override rows in a single patch.
    pub max_entries_per_theme_patch: u16,
}

impl Default for AdmissionLimits {
    fn default() -> Self {
        Self {
            max_skin_lut_variants: MAX_SKIN_LUT_VARIANTS,
            max_skin_lut_entries: MAX_SKIN_LUT_ENTRIES,
            max_wire_attachments: DEFAULT_MAX_WIRE_ATTACHMENTS,
            max_wire_sparse_edges: DEFAULT_MAX_WIRE_SPARSE_EDGES,
            max_custom_wire_roles: DEFAULT_MAX_CUSTOM_WIRE_ROLES,
            max_custom_wire_protocols: DEFAULT_MAX_CUSTOM_WIRE_PROTOCOLS,
            max_state_scopes: DEFAULT_MAX_STATE_SCOPES,
            max_state_scope_bindings: DEFAULT_MAX_STATE_SCOPE_BINDINGS,
            max_theme_patch_contexts: DEFAULT_MAX_THEME_PATCH_CONTEXTS,
            max_theme_patch_entries: DEFAULT_MAX_THEME_PATCH_ENTRIES,
            max_entries_per_theme_patch: DEFAULT_MAX_ENTRIES_PER_THEME_PATCH,
        }
    }
}

impl AdmissionLimits {
    /// Configures structural admission budgets.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Returns the effective skin variant cap, clamped to the ABI v1 ceiling (`<= 64`).
    #[inline]
    pub const fn effective_skin_lut_variants(&self) -> u16 {
        if self.max_skin_lut_variants < MAX_SKIN_LUT_VARIANTS {
            self.max_skin_lut_variants
        } else {
            MAX_SKIN_LUT_VARIANTS
        }
    }

    /// Returns the effective post-specialization LUT entry cap, clamped to the ABI v1 ceiling (`<= 512`).
    #[inline]
    pub const fn effective_skin_lut_entries(&self) -> u16 {
        if self.max_skin_lut_entries < MAX_SKIN_LUT_ENTRIES {
            self.max_skin_lut_entries
        } else {
            MAX_SKIN_LUT_ENTRIES
        }
    }

    /// Monotonically tightens every budget field against `other` and clamps ABI v1 hard ceilings.
    ///
    /// Any artifact rejected under `self` or `other` is guaranteed to remain rejected under
    /// `self.tighten(other)`.
    #[must_use]
    pub const fn tighten(self, other: &Self) -> Self {
        let Self {
            max_skin_lut_variants,
            max_skin_lut_entries,
            max_wire_attachments,
            max_wire_sparse_edges,
            max_custom_wire_roles,
            max_custom_wire_protocols,
            max_state_scopes,
            max_state_scope_bindings,
            max_theme_patch_contexts,
            max_theme_patch_entries,
            max_entries_per_theme_patch,
        } = self;
        let Self {
            max_skin_lut_variants: o_variants,
            max_skin_lut_entries: o_entries,
            max_wire_attachments: o_wire_att,
            max_wire_sparse_edges: o_wire_edges,
            max_custom_wire_roles: o_roles,
            max_custom_wire_protocols: o_protocols,
            max_state_scopes: o_scopes,
            max_state_scope_bindings: o_scope_bindings,
            max_theme_patch_contexts: o_patch_ctx,
            max_theme_patch_entries: o_patch_ent,
            max_entries_per_theme_patch: o_per_patch,
        } = *other;
        const fn min_u16(a: u16, b: u16) -> u16 {
            if a < b { a } else { b }
        }
        const fn min_u32(a: u32, b: u32) -> u32 {
            if a < b { a } else { b }
        }
        Self {
            max_skin_lut_variants: min_u16(
                min_u16(max_skin_lut_variants, o_variants),
                MAX_SKIN_LUT_VARIANTS,
            ),
            max_skin_lut_entries: min_u16(
                min_u16(max_skin_lut_entries, o_entries),
                MAX_SKIN_LUT_ENTRIES,
            ),
            max_wire_attachments: min_u32(max_wire_attachments, o_wire_att),
            max_wire_sparse_edges: min_u32(max_wire_sparse_edges, o_wire_edges),
            max_custom_wire_roles: min_u32(max_custom_wire_roles, o_roles),
            max_custom_wire_protocols: min_u32(max_custom_wire_protocols, o_protocols),
            max_state_scopes: min_u16(max_state_scopes, o_scopes),
            max_state_scope_bindings: min_u32(max_state_scope_bindings, o_scope_bindings),
            max_theme_patch_contexts: min_u32(max_theme_patch_contexts, o_patch_ctx),
            max_theme_patch_entries: min_u32(max_theme_patch_entries, o_patch_ent),
            max_entries_per_theme_patch: min_u16(max_entries_per_theme_patch, o_per_patch),
        }
    }
}

/// Validates a specialized skin LUT against the `<= 64` variant and `<= 512` entry budgets (`G13`)
/// as well as the caller's tightened [`AdmissionLimits`].
pub fn check_skin_lut_budget(
    variants: u16,
    entry_count: u16,
    pseudo_mask: PseudoStateMask,
    limits: &AdmissionLimits,
) -> Result<(), LoadError> {
    if variants == 0 || entry_count == 0 {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    if variants > limits.effective_skin_lut_variants()
        || entry_count > limits.effective_skin_lut_entries()
    {
        return Err(LoadError::QuotaExceededFailClosed);
    }
    // `pseudo_mask.count_ones() <= 24` and `variants <= 64`, so `variants << popcount <= 2^30`.
    let max_reachable = u64::from(variants) << pseudo_mask.count_ones();
    if u64::from(entry_count) > max_reachable {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    Ok(())
}

/// 12-pool watermark relocation bases (including `type_base: u16` to avoid `0x04 TypeTable` collisions across bundles).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PoolRelocationBase {
    /// Offset added to local static RGBA indices.
    pub static_ink_base: u32,
    /// Offset added to local gradient template indices.
    pub static_grad_base: u32,
    /// First relocated background image template index.
    pub bg_image_base: u32,
    /// First relocated text metric record index.
    pub text_metrics_base: u32,
    /// Base index for sizing clamp descriptors.
    pub sizing_clamp_base: u32,
    /// Base index for static length calculations.
    pub calc_base: u32,
    /// Base index for skin lookup tables.
    pub skin_lut_base: u32,
    /// Base index for animation keyframes.
    pub keyframe_base: u32,
    /// Base index for flat expression programs.
    pub dag_base: u32,
    /// Offset added to local font family indices.
    pub font_base: u32,
    /// Offset added to local asset indices.
    pub asset_base: u32,
    /// Relocation offset for nominal type IDs.
    pub type_base: u16,
}

impl PoolRelocationBase {
    /// Advances every pool watermark, rejecting arithmetic overflow and any
    /// index that would collide with a reserved ABI tag.
    pub fn checked_advance(self, counts: Self) -> Result<Self, LoadError> {
        macro_rules! add {
            ($field:ident, $max:expr) => {
                self.$field
                    .checked_add(counts.$field)
                    .filter(|&n| n <= $max)
                    .ok_or(LoadError::QuotaExceededFailClosed)?
            };
        }
        Ok(Self {
            static_ink_base: self
                .static_ink_base
                .checked_add(counts.static_ink_base)
                .filter(|&n| n < crate::INK_SENTINEL_PREFIX)
                .ok_or(LoadError::QuotaExceededFailClosed)?,
            static_grad_base: add!(static_grad_base, 1 << 29),
            bg_image_base: add!(bg_image_base, u32::MAX),
            text_metrics_base: add!(text_metrics_base, u32::MAX),
            sizing_clamp_base: add!(sizing_clamp_base, crate::CALC_POOL_INDEX_MASK + 1),
            calc_base: add!(calc_base, crate::CALC_POOL_INDEX_MASK + 1),
            skin_lut_base: add!(skin_lut_base, u32::MAX),
            keyframe_base: add!(keyframe_base, u32::MAX),
            dag_base: add!(dag_base, u32::MAX),
            font_base: add!(font_base, u32::MAX),
            asset_base: add!(asset_base, u32::MAX),
            type_base: add!(type_base, 0x8000 - crate::FIRST_NOMINAL_TYPE_ID),
        })
    }
}

#[cfg(test)]
#[test]
fn relocation_checks_each_pool_at_its_index_limit() {
    macro_rules! check {
        ($field:ident, $limit:expr) => {{
            let last = PoolRelocationBase {
                $field: $limit,
                ..Default::default()
            };
            let one = PoolRelocationBase {
                $field: 1,
                ..Default::default()
            };
            let previous = PoolRelocationBase {
                $field: $limit - 1,
                ..Default::default()
            };
            assert_eq!(previous.checked_advance(one), Ok(last));
            assert_eq!(
                last.checked_advance(one),
                Err(LoadError::QuotaExceededFailClosed)
            );
        }};
    }
    check!(static_ink_base, 0x3fff_feff);
    check!(static_grad_base, 1 << 29);
    check!(bg_image_base, u32::MAX);
    check!(text_metrics_base, u32::MAX);
    check!(sizing_clamp_base, crate::CALC_POOL_INDEX_MASK + 1);
    check!(calc_base, crate::CALC_POOL_INDEX_MASK + 1);
    check!(skin_lut_base, u32::MAX);
    check!(keyframe_base, u32::MAX);
    check!(dag_base, u32::MAX);
    check!(font_base, u32::MAX);
    check!(asset_base, u32::MAX);
    check!(type_base, 0x8000 - crate::FIRST_NOMINAL_TYPE_ID);
}

/// Host admission budgets and security policies for loading `App` and `Mod` bundles (`§4.1`).
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct MountProfile {
    /// Largest accepted App bundle in bytes.
    pub max_app_bundle_bytes: u32,
    /// Largest accepted Mod bundle in bytes.
    pub max_mod_bundle_bytes: u32,
    /// Largest accepted Mod archive in bytes.
    pub max_mod_pak_bytes: u64,
    /// Maximum texture extent along either axis in pixels.
    pub max_texture_dimension: u32,
    /// Reject unsigned bundles and require successful signature verification.
    pub require_ed25519_signature: bool,
    /// Verify a present signature even when signing is optional.
    pub verify_optional_signature: bool,
    /// Permit Mods to use extended color headroom.
    pub allow_mod_hdr_headroom: bool,
    /// Layer budget for offscreen Mod rendering.
    pub max_mod_offscreen_layers: u16,
    /// Maximum Mod blur radius in density-independent pixels.
    pub max_mod_blur_radius_dp: f32,
    /// Slot budget for dynamic Mod colors.
    pub max_mod_dynamic_ink_slots: u16,
    /// Slot budget for dynamic Mod gradients.
    pub max_mod_dynamic_gradient_slots: u16,
    /// Shared dynamic slot budget for Mod clamps and calculations.
    pub max_mod_dynamic_clamp_calc_slots: u16,
    /// Budget for simultaneous Mod animation tracks.
    pub max_mod_total_anim_tracks: u16,
    /// Mod font atlas memory budget in bytes.
    pub max_mod_font_atlas_bytes: u32,
    /// Mod texture atlas memory budget in bytes.
    pub max_mod_texture_atlas_bytes: u32,
    /// Minimum separation between Mod cues in milliseconds.
    pub min_mod_cue_interval_ms: u16,
    /// Structural limits applied to tables and skin variants.
    pub admission_limits: AdmissionLimits,
}

impl MountProfile {
    /// Stable cache scope for compilation and admission under this exact policy.
    /// Kept separate from the format fingerprint so changing a host budget never
    /// invalidates cooked images on other hosts.
    pub fn compile_profile_digest(&self) -> [u8; 16] {
        let Self {
            max_app_bundle_bytes,
            max_mod_bundle_bytes,
            max_mod_pak_bytes,
            max_texture_dimension,
            require_ed25519_signature,
            verify_optional_signature,
            allow_mod_hdr_headroom,
            max_mod_offscreen_layers,
            max_mod_blur_radius_dp,
            max_mod_dynamic_ink_slots,
            max_mod_dynamic_gradient_slots,
            max_mod_dynamic_clamp_calc_slots,
            max_mod_total_anim_tracks,
            max_mod_font_atlas_bytes,
            max_mod_texture_atlas_bytes,
            min_mod_cue_interval_ms,
            admission_limits,
        } = *self;
        let AdmissionLimits {
            max_skin_lut_variants,
            max_skin_lut_entries,
            max_wire_attachments,
            max_wire_sparse_edges,
            max_custom_wire_roles,
            max_custom_wire_protocols,
            max_state_scopes,
            max_state_scope_bindings,
            max_theme_patch_contexts,
            max_theme_patch_entries,
            max_entries_per_theme_patch,
        } = admission_limits;
        let mut hash = crate::Blake3Hasher::new();
        hash.update(b"fret-pso-profile-v1");
        hash.update(&max_app_bundle_bytes.to_le_bytes());
        hash.update(&max_mod_bundle_bytes.to_le_bytes());
        hash.update(&max_mod_pak_bytes.to_le_bytes());
        hash.update(&max_texture_dimension.to_le_bytes());
        hash.update(&[u8::from(require_ed25519_signature)]);
        hash.update(&[u8::from(verify_optional_signature)]);
        hash.update(&[u8::from(allow_mod_hdr_headroom)]);
        hash.update(&max_mod_offscreen_layers.to_le_bytes());
        hash.update(&max_mod_blur_radius_dp.to_le_bytes());
        hash.update(&max_mod_dynamic_ink_slots.to_le_bytes());
        hash.update(&max_mod_dynamic_gradient_slots.to_le_bytes());
        hash.update(&max_mod_dynamic_clamp_calc_slots.to_le_bytes());
        hash.update(&max_mod_total_anim_tracks.to_le_bytes());
        hash.update(&max_mod_font_atlas_bytes.to_le_bytes());
        hash.update(&max_mod_texture_atlas_bytes.to_le_bytes());
        hash.update(&min_mod_cue_interval_ms.to_le_bytes());
        hash.update(&max_skin_lut_variants.to_le_bytes());
        hash.update(&max_skin_lut_entries.to_le_bytes());
        hash.update(&max_wire_attachments.to_le_bytes());
        hash.update(&max_wire_sparse_edges.to_le_bytes());
        hash.update(&max_custom_wire_roles.to_le_bytes());
        hash.update(&max_custom_wire_protocols.to_le_bytes());
        hash.update(&max_state_scopes.to_le_bytes());
        hash.update(&max_state_scope_bindings.to_le_bytes());
        hash.update(&max_theme_patch_contexts.to_le_bytes());
        hash.update(&max_theme_patch_entries.to_le_bytes());
        hash.update(&max_entries_per_theme_patch.to_le_bytes());
        let mut digest = [0; 16];
        digest.copy_from_slice(hash.finalize().split_at(16).0);
        digest
    }

    /// Configures the host's admission limits and signature policy.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Monotonically tightens every security policy and resource budget against `other`.
    ///
    /// Non-finite or negative `max_mod_blur_radius_dp` values fail closed to `0.0`.
    #[must_use]
    pub fn tighten(self, other: &Self) -> Self {
        let Self {
            max_app_bundle_bytes,
            max_mod_bundle_bytes,
            max_mod_pak_bytes,
            max_texture_dimension,
            require_ed25519_signature,
            verify_optional_signature,
            allow_mod_hdr_headroom,
            max_mod_offscreen_layers,
            max_mod_blur_radius_dp,
            max_mod_dynamic_ink_slots,
            max_mod_dynamic_gradient_slots,
            max_mod_dynamic_clamp_calc_slots,
            max_mod_total_anim_tracks,
            max_mod_font_atlas_bytes,
            max_mod_texture_atlas_bytes,
            min_mod_cue_interval_ms,
            admission_limits,
        } = self;
        let Self {
            max_app_bundle_bytes: o_app_bytes,
            max_mod_bundle_bytes: o_mod_bytes,
            max_mod_pak_bytes: o_pak_bytes,
            max_texture_dimension: o_tex_dim,
            require_ed25519_signature: o_req_sig,
            verify_optional_signature: o_ver_sig,
            allow_mod_hdr_headroom: o_hdr,
            max_mod_offscreen_layers: o_layers,
            max_mod_blur_radius_dp: o_blur,
            max_mod_dynamic_ink_slots: o_ink,
            max_mod_dynamic_gradient_slots: o_grad,
            max_mod_dynamic_clamp_calc_slots: o_calc,
            max_mod_total_anim_tracks: o_tracks,
            max_mod_font_atlas_bytes: o_font_bytes,
            max_mod_texture_atlas_bytes: o_tex_bytes,
            min_mod_cue_interval_ms: o_cue_ms,
            admission_limits: o_limits,
        } = *other;
        let tight_blur = if !max_mod_blur_radius_dp.is_finite()
            || !o_blur.is_finite()
            || max_mod_blur_radius_dp < 0.0
            || o_blur < 0.0
        {
            // Fail closed for every Mod (including 0.0-blur Mods) while staying finite for
            // PartialEq, commutativity, and idempotence (`P0-3`).
            -1.0
        } else {
            max_mod_blur_radius_dp.min(o_blur).min(64.0)
        };
        Self {
            max_app_bundle_bytes: max_app_bundle_bytes.min(o_app_bytes),
            max_mod_bundle_bytes: max_mod_bundle_bytes.min(o_mod_bytes),
            max_mod_pak_bytes: max_mod_pak_bytes.min(o_pak_bytes),
            max_texture_dimension: max_texture_dimension.min(o_tex_dim),
            require_ed25519_signature: require_ed25519_signature || o_req_sig,
            verify_optional_signature: verify_optional_signature || o_ver_sig,
            allow_mod_hdr_headroom: allow_mod_hdr_headroom && o_hdr,
            max_mod_offscreen_layers: max_mod_offscreen_layers.min(o_layers),
            max_mod_blur_radius_dp: tight_blur,
            max_mod_dynamic_ink_slots: max_mod_dynamic_ink_slots.min(o_ink),
            max_mod_dynamic_gradient_slots: max_mod_dynamic_gradient_slots.min(o_grad),
            max_mod_dynamic_clamp_calc_slots: max_mod_dynamic_clamp_calc_slots.min(o_calc),
            max_mod_total_anim_tracks: max_mod_total_anim_tracks.min(o_tracks),
            max_mod_font_atlas_bytes: max_mod_font_atlas_bytes.min(o_font_bytes),
            max_mod_texture_atlas_bytes: max_mod_texture_atlas_bytes.min(o_tex_bytes),
            min_mod_cue_interval_ms: min_mod_cue_interval_ms.max(o_cue_ms),
            admission_limits: admission_limits.tighten(&o_limits),
        }
    }
}

impl Default for MountProfile {
    fn default() -> Self {
        Self {
            max_app_bundle_bytes: 32 * 1024 * 1024,
            max_mod_bundle_bytes: 4 * 1024 * 1024,
            max_mod_pak_bytes: 64 * 1024 * 1024,
            max_texture_dimension: 4096,
            require_ed25519_signature: false,
            verify_optional_signature: true,
            allow_mod_hdr_headroom: false,
            max_mod_offscreen_layers: 4,
            max_mod_blur_radius_dp: 64.0,
            max_mod_dynamic_ink_slots: 64,
            max_mod_dynamic_gradient_slots: 16,
            max_mod_dynamic_clamp_calc_slots: 32,
            max_mod_total_anim_tracks: 32,
            max_mod_font_atlas_bytes: 8 * 1024 * 1024,
            max_mod_texture_atlas_bytes: 16 * 1024 * 1024,
            min_mod_cue_interval_ms: 80,
            admission_limits: AdmissionLimits::default(),
        }
    }
}

/// Decoded `0x01 StaticAdmission` 48 B resource/version header (`§3.7`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct StaticAdmissionSummary {
    /// Declared offscreen layer demand.
    pub offscreen_layers: u16,
    /// Runtime color slots claimed by the bundle.
    pub dynamic_ink_slots: u16,
    /// Runtime gradient slots claimed by the bundle.
    pub dynamic_gradient_slots: u16,
    /// Runtime sizing slots shared by clamps and calculations.
    pub dynamic_clamp_calc_slots: u16,
    /// Peak simultaneous animation tracks claimed.
    pub concurrent_anim_tracks: u16,
    /// Largest requested blur radius in density-independent pixels.
    pub max_blur_radius_dp: f32,
    /// Declared font atlas footprint in bytes.
    pub font_atlas_bytes: u32,
    /// Declared texture atlas footprint in bytes.
    pub texture_atlas_bytes: u32,
    /// Package version as major, minor and patch components.
    pub pkg_semver: [u16; 3],
    /// Inclusive lower bound on the target package version.
    pub target_min_semver: [u16; 3],
    /// Exclusive upper bound on the target package version.
    pub target_max_excl_semver: [u16; 3],
    /// Whether the target version bounds apply.
    pub has_target_range: bool,
}

impl StaticAdmissionSummary {
    /// Sets the offscreen layers.
    #[must_use]
    pub const fn with_offscreen_layers(mut self, offscreen_layers: u16) -> Self {
        self.offscreen_layers = offscreen_layers;
        self
    }

    /// Sets the dynamic ink slots.
    #[must_use]
    pub const fn with_dynamic_ink_slots(mut self, dynamic_ink_slots: u16) -> Self {
        self.dynamic_ink_slots = dynamic_ink_slots;
        self
    }

    /// Sets the dynamic gradient slots.
    #[must_use]
    pub const fn with_dynamic_gradient_slots(mut self, dynamic_gradient_slots: u16) -> Self {
        self.dynamic_gradient_slots = dynamic_gradient_slots;
        self
    }

    /// Sets the runtime sizing slot count.
    #[must_use]
    pub const fn with_dynamic_clamp_calc_slots(mut self, dynamic_clamp_calc_slots: u16) -> Self {
        self.dynamic_clamp_calc_slots = dynamic_clamp_calc_slots;
        self
    }

    /// Sets the concurrent anim tracks.
    #[must_use]
    pub const fn with_concurrent_anim_tracks(mut self, concurrent_anim_tracks: u16) -> Self {
        self.concurrent_anim_tracks = concurrent_anim_tracks;
        self
    }

    /// Sets the maximum blur radius in density-independent pixels.
    #[must_use]
    pub const fn with_max_blur_radius_dp(mut self, max_blur_radius_dp: f32) -> Self {
        self.max_blur_radius_dp = max_blur_radius_dp;
        self
    }

    /// Sets the font atlas bytes.
    #[must_use]
    pub const fn with_font_atlas_bytes(mut self, font_atlas_bytes: u32) -> Self {
        self.font_atlas_bytes = font_atlas_bytes;
        self
    }

    /// Sets the texture atlas bytes.
    #[must_use]
    pub const fn with_texture_atlas_bytes(mut self, texture_atlas_bytes: u32) -> Self {
        self.texture_atlas_bytes = texture_atlas_bytes;
        self
    }

    /// Sets the package version.
    #[must_use]
    pub const fn with_pkg_semver(mut self, pkg_semver: [u16; 3]) -> Self {
        self.pkg_semver = pkg_semver;
        self
    }

    /// Decodes and validates the exact 48 B `0x01 StaticAdmission` section.
    pub fn decode_48b(sec: &[u8], role: BundleRole) -> Result<Self, LoadError> {
        if sec.len() != STATIC_ADMISSION_LEN {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let r = SafeBytes(sec);
        let reserved_u16 = r.u16_le(10).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let semver_flags = r.u16_le(42).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let reserved_u32 = r.u32_le(44).ok_or(LoadError::InvalidHeaderOrDigest)?;
        if reserved_u16 != 0 || (semver_flags & !1) != 0 || reserved_u32 != 0 {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let has_target_range = (semver_flags & 1) != 0;
        if (role == BundleRole::Mod && !has_target_range)
            || (role == BundleRole::App && has_target_range)
        {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let read_semver = |off: usize| -> Option<[u16; 3]> {
            Some([r.u16_le(off)?, r.u16_le(off + 2)?, r.u16_le(off + 4)?])
        };
        let target_min_semver = read_semver(30).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let target_max_excl_semver = read_semver(36).ok_or(LoadError::InvalidHeaderOrDigest)?;
        if has_target_range {
            if target_min_semver >= target_max_excl_semver {
                return Err(LoadError::InvalidHeaderOrDigest);
            }
        } else if target_min_semver != [0; 3] || target_max_excl_semver != [0; 3] {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        Ok(Self {
            offscreen_layers: r.u16_le(0).ok_or(LoadError::InvalidHeaderOrDigest)?,
            dynamic_ink_slots: r.u16_le(2).ok_or(LoadError::InvalidHeaderOrDigest)?,
            dynamic_gradient_slots: r.u16_le(4).ok_or(LoadError::InvalidHeaderOrDigest)?,
            dynamic_clamp_calc_slots: r.u16_le(6).ok_or(LoadError::InvalidHeaderOrDigest)?,
            concurrent_anim_tracks: r.u16_le(8).ok_or(LoadError::InvalidHeaderOrDigest)?,
            max_blur_radius_dp: r.f32_le(12).ok_or(LoadError::InvalidHeaderOrDigest)?,
            font_atlas_bytes: r.u32_le(16).ok_or(LoadError::InvalidHeaderOrDigest)?,
            texture_atlas_bytes: r.u32_le(20).ok_or(LoadError::InvalidHeaderOrDigest)?,
            pkg_semver: read_semver(24).ok_or(LoadError::InvalidHeaderOrDigest)?,
            target_min_semver,
            target_max_excl_semver,
            has_target_range,
        })
    }
}

/// Validates Mod binary SemVer compatibility, declared vs. derived bounds, and cumulative `MountProfile` quotas.
pub fn check_mod_admission_and_semver(
    host_semver: [u16; 3],
    already_used: &StaticAdmissionSummary,
    declared: &StaticAdmissionSummary,
    derived_min: &StaticAdmissionSummary,
    profile: &MountProfile,
) -> Result<StaticAdmissionSummary, LoadError> {
    if !declared.has_target_range
        || host_semver < declared.target_min_semver
        || host_semver >= declared.target_max_excl_semver
    {
        return Err(LoadError::BindingOrVersionMismatch);
    }
    if !declared.max_blur_radius_dp.is_finite()
        || !derived_min.max_blur_radius_dp.is_finite()
        || !profile.max_mod_blur_radius_dp.is_finite()
        || profile.max_mod_blur_radius_dp < 0.0
        || declared.max_blur_radius_dp < 0.0
        || declared.max_blur_radius_dp < derived_min.max_blur_radius_dp
        || declared.offscreen_layers < derived_min.offscreen_layers
        || declared.dynamic_ink_slots < derived_min.dynamic_ink_slots
        || declared.dynamic_gradient_slots < derived_min.dynamic_gradient_slots
        || declared.dynamic_clamp_calc_slots < derived_min.dynamic_clamp_calc_slots
        || declared.concurrent_anim_tracks < derived_min.concurrent_anim_tracks
        || declared.font_atlas_bytes < derived_min.font_atlas_bytes
        || declared.texture_atlas_bytes < derived_min.texture_atlas_bytes
        || declared.max_blur_radius_dp > profile.max_mod_blur_radius_dp.min(64.0)
    {
        return Err(LoadError::ModPolicyOrBoundsViolation);
    }

    let offscreen_layers = already_used
        .offscreen_layers
        .checked_add(declared.offscreen_layers)
        .filter(|&v| v <= profile.max_mod_offscreen_layers)
        .ok_or(LoadError::QuotaExceededFailClosed)?;
    let dynamic_ink_slots = already_used
        .dynamic_ink_slots
        .checked_add(declared.dynamic_ink_slots)
        .filter(|&v| v <= profile.max_mod_dynamic_ink_slots)
        .ok_or(LoadError::QuotaExceededFailClosed)?;
    let dynamic_gradient_slots = already_used
        .dynamic_gradient_slots
        .checked_add(declared.dynamic_gradient_slots)
        .filter(|&v| v <= profile.max_mod_dynamic_gradient_slots)
        .ok_or(LoadError::QuotaExceededFailClosed)?;
    let dynamic_clamp_calc_slots = already_used
        .dynamic_clamp_calc_slots
        .checked_add(declared.dynamic_clamp_calc_slots)
        .filter(|&v| v <= profile.max_mod_dynamic_clamp_calc_slots)
        .ok_or(LoadError::QuotaExceededFailClosed)?;
    let concurrent_anim_tracks = already_used
        .concurrent_anim_tracks
        .checked_add(declared.concurrent_anim_tracks)
        .filter(|&v| v <= profile.max_mod_total_anim_tracks)
        .ok_or(LoadError::QuotaExceededFailClosed)?;
    let font_atlas_bytes = already_used
        .font_atlas_bytes
        .checked_add(declared.font_atlas_bytes)
        .filter(|&v| v <= profile.max_mod_font_atlas_bytes)
        .ok_or(LoadError::QuotaExceededFailClosed)?;
    let texture_atlas_bytes = already_used
        .texture_atlas_bytes
        .checked_add(declared.texture_atlas_bytes)
        .filter(|&v| v <= profile.max_mod_texture_atlas_bytes)
        .ok_or(LoadError::QuotaExceededFailClosed)?;

    Ok(StaticAdmissionSummary {
        offscreen_layers,
        dynamic_ink_slots,
        dynamic_gradient_slots,
        dynamic_clamp_calc_slots,
        concurrent_anim_tracks,
        max_blur_radius_dp: already_used
            .max_blur_radius_dp
            .max(declared.max_blur_radius_dp),
        font_atlas_bytes,
        texture_atlas_bytes,
        ..StaticAdmissionSummary::default()
    })
}

/// Mod motion timing verification (required on `0x09` and `0x0E`):
/// blocks strobe (`iterations > 16.0`), zero-duration spin, infinite loops, `reduced_motion: .keep`, and zombie exit-snapshot DoS.
#[inline]
pub fn verify_mod_motion_timing(
    duration_ms: f32,
    delay_ms: f32,
    iterations: f32,
    is_exit_phase: bool,
    is_infinite: bool,
    reduced_motion_keep: bool,
) -> Result<(), LoadError> {
    if is_infinite
        || reduced_motion_keep
        || !duration_ms.is_finite()
        || !delay_ms.is_finite()
        || !iterations.is_finite()
        || duration_ms < 0.0
        || delay_ms < 0.0
        || !(0.0..=16.0).contains(&iterations)
        || (duration_ms == 0.0 && iterations > 1.0)
    {
        return Err(LoadError::ModPolicyOrBoundsViolation);
    }
    let total = delay_ms + duration_ms * iterations;
    let cap = if is_exit_phase { 500.0 } else { 2000.0 };
    if !total.is_finite() || total > cap {
        return Err(LoadError::ModPolicyOrBoundsViolation);
    }
    Ok(())
}
