//! Physical optical parameters and payload codec for Fret's Liquid Glass material.
//!
//! [`LiquidGlassParams`] packs into a 64-byte little-endian instance payload consumed
//! directly by the GPU backdrop shader (`crates/fret-wgpu/src/liquid_glass.rs`) and
//! the software fallback (`crates/fret-cpu/src/liquid_glass.rs`).

use crate::Color;

/// Canonical registered material name for Fret's Liquid Glass surface.
pub const LIQUID_GLASS_MATERIAL: &str = "@fret/liquid-glass";

/// Accessibility flag: render an elevated solid squircle without backdrop distortion.
pub const LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY: u32 = 1 << 0;

/// Accessibility flag: disable chromatic dispersion, boost tint opacity, and draw a crisp contrast rim.
pub const LIQUID_GLASS_FLAG_INCREASE_CONTRAST: u32 = 1 << 1;

/// Accessibility flag: lock specular light direction to the static canonical top-left angle.
pub const LIQUID_GLASS_FLAG_REDUCE_MOTION: u32 = 1 << 2;

/// Canonical top-left 135-degree directional light angle in screen coordinates (`+x` right, `+y` down).
pub const LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD: f32 = -2.356;

const CORNER_EXPONENT_MIN: f32 = 2.0;
const CORNER_EXPONENT_MAX: f32 = 6.0;
const IOR_MIN: f32 = 1.0;
const IOR_MAX: f32 = 2.5;
const MAX_REFRACT_STRENGTH: f32 = 4.0;
const MAX_DISPERSION: f32 = 1.0;
const MAX_VIBRANCY: f32 = 3.0;
const MAX_SPECULAR: f32 = 3.0;

/// Physical optical parameters for a curved Liquid Glass surface.
///
/// All spatial lengths (`corner_radius`, `bezel_width`, `bezel_height`) are in logical
/// draw-list coordinates (dp) and scale automatically with the surface's `scale_factor`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct LiquidGlassParams {
    /// Outer corner radius in logical pixels (default `24.0`).
    pub corner_radius: f32,
    /// Superellipse corner exponent in `[2.0, 6.0]` (default `4.5`, G2 continuous squircle).
    pub corner_exponent: f32,
    /// Width of the curved refractive rim in logical pixels (default `18.0`).
    pub bezel_width: f32,
    /// Optical dome height / thickness of the curved bezel in logical pixels (default `10.0`).
    pub bezel_height: f32,
    /// Index of refraction in `[1.0, 2.5]` (default `1.48`, optical crown glass).
    pub ior: f32,
    /// Multiplier applied to Snell refraction displacement along the curved rim (default `1.0`).
    pub refract_strength: f32,
    /// RGB prism chromatic dispersion strength along the curved bezel (default `0.18`).
    pub dispersion: f32,
    /// Blend factor in `[0.0, 1.0]` between sharp refracted scene and pre-blurred frost (default `0.32`).
    pub frost: f32,
    /// Linear RGBA glass tint composited over the refracted backdrop (default white at alpha `42/255`).
    pub tint: Color,
    /// Linear Rec.709 saturation boost applied to the refracted backdrop (default `1.28`).
    pub vibrancy: f32,
    /// Directional Fresnel sheen and rim specular highlight intensity (default `0.85`).
    pub specular: f32,
    /// Directional light azimuth in radians (`+x` right, `+y` down; default `-2.356`, top-left 135°).
    pub light_angle_rad: f32,
    /// Accessibility and behavior bitmask (`LIQUID_GLASS_FLAG_*`; default `0`).
    pub flags: u32,
}

impl Default for LiquidGlassParams {
    fn default() -> Self {
        Self {
            corner_radius: 24.0,
            corner_exponent: 4.5,
            bezel_width: 18.0,
            bezel_height: 10.0,
            ior: 1.48,
            refract_strength: 1.0,
            dispersion: 0.18,
            frost: 0.32,
            tint: Color::from_srgb8(255, 255, 255, 42),
            vibrancy: 1.28,
            specular: 0.85,
            light_angle_rad: LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD,
            flags: 0,
        }
    }
}

impl LiquidGlassParams {
    /// Crystal-clear dock pill and floating control preset: crisp edge refraction,
    /// subtle RGB dispersion, light frost (`0.22`), and sharp specular rim.
    #[must_use]
    pub fn clear_apple() -> Self {
        Self {
            corner_radius: 38.0,
            corner_exponent: 4.5,
            bezel_width: 20.0,
            bezel_height: 11.0,
            ior: 1.50,
            refract_strength: 1.15,
            dispersion: 0.16,
            frost: 0.22,
            tint: Color::from_srgb8(255, 255, 255, 34),
            vibrancy: 1.32,
            specular: 0.92,
            light_angle_rad: LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD,
            flags: 0,
        }
    }

    /// Frosted desktop panel preset: softer frost (`0.58`), gentler refraction,
    /// elevated vibrancy (`1.35`), and higher translucent tint for legible foreground content.
    #[must_use]
    pub fn frosted_panel() -> Self {
        Self {
            corner_radius: 32.0,
            corner_exponent: 4.5,
            bezel_width: 16.0,
            bezel_height: 8.5,
            ior: 1.44,
            refract_strength: 0.72,
            dispersion: 0.10,
            frost: 0.58,
            tint: Color::from_srgb8(255, 255, 255, 68),
            vibrancy: 1.35,
            specular: 0.82,
            light_angle_rad: LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD,
            flags: 0,
        }
    }

    /// Bold optical magnifier / lens preset: wide convex bezel (`28.0`), strong refraction
    /// (`1.45`), prominent RGB prism dispersion (`0.28`), and minimal frost (`0.08`).
    #[must_use]
    pub fn crystal_lens() -> Self {
        Self {
            corner_radius: 46.0,
            corner_exponent: 4.2,
            bezel_width: 28.0,
            bezel_height: 15.0,
            ior: 1.56,
            refract_strength: 1.45,
            dispersion: 0.28,
            frost: 0.08,
            tint: Color::from_srgb8(255, 255, 255, 22),
            vibrancy: 1.24,
            specular: 1.0,
            light_angle_rad: LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD,
            flags: 0,
        }
    }

    /// Dark-mode obsidian glass preset: deep translucent dark tint with crisp cool-white rim gleam.
    #[must_use]
    pub fn dark_glass() -> Self {
        Self {
            corner_radius: 34.0,
            corner_exponent: 4.5,
            bezel_width: 18.0,
            bezel_height: 10.0,
            ior: 1.48,
            refract_strength: 0.95,
            dispersion: 0.14,
            frost: 0.42,
            tint: Color::from_srgb8(22, 24, 30, 115),
            vibrancy: 1.26,
            specular: 0.95,
            light_angle_rad: LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD,
            flags: 0,
        }
    }

    /// Sets or clears [`LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY`].
    #[must_use]
    pub const fn with_reduced_transparency(mut self, enabled: bool) -> Self {
        if enabled {
            self.flags |= LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY;
        } else {
            self.flags &= !LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY;
        }
        self
    }

    /// Sets or clears [`LIQUID_GLASS_FLAG_INCREASE_CONTRAST`].
    #[must_use]
    pub const fn with_increased_contrast(mut self, enabled: bool) -> Self {
        if enabled {
            self.flags |= LIQUID_GLASS_FLAG_INCREASE_CONTRAST;
        } else {
            self.flags &= !LIQUID_GLASS_FLAG_INCREASE_CONTRAST;
        }
        self
    }

    /// Sets or clears [`LIQUID_GLASS_FLAG_REDUCE_MOTION`].
    #[must_use]
    pub const fn with_reduced_motion(mut self, enabled: bool) -> Self {
        if enabled {
            self.flags |= LIQUID_GLASS_FLAG_REDUCE_MOTION;
        } else {
            self.flags &= !LIQUID_GLASS_FLAG_REDUCE_MOTION;
        }
        self
    }

    /// Sets the outer corner radius in logical pixels.
    #[must_use]
    pub const fn with_corner_radius(mut self, radius: f32) -> Self {
        self.corner_radius = radius;
        self
    }

    /// Sets the curved rim width and dome height in logical pixels.
    #[must_use]
    pub const fn with_bezel(mut self, width: f32, height: f32) -> Self {
        self.bezel_width = width;
        self.bezel_height = height;
        self
    }

    /// Sets the frost blend factor in `[0.0, 1.0]`.
    #[must_use]
    pub const fn with_frost(mut self, frost: f32) -> Self {
        self.frost = frost;
        self
    }

    /// Sets the chromatic dispersion strength along the curved bezel.
    #[must_use]
    pub const fn with_dispersion(mut self, dispersion: f32) -> Self {
        self.dispersion = dispersion;
        self
    }

    /// Sets the refraction displacement strength multiplier.
    #[must_use]
    pub const fn with_refract_strength(mut self, refract_strength: f32) -> Self {
        self.refract_strength = refract_strength;
        self
    }

    /// Sets the glass tint color.
    #[must_use]
    pub const fn with_tint(mut self, tint: Color) -> Self {
        self.tint = tint;
        self
    }

    /// Sets the linear Rec.709 vibrancy multiplier.
    #[must_use]
    pub const fn with_vibrancy(mut self, vibrancy: f32) -> Self {
        self.vibrancy = vibrancy;
        self
    }

    /// Sets the directional Fresnel and rim specular intensity.
    #[must_use]
    pub const fn with_specular(mut self, specular: f32) -> Self {
        self.specular = specular;
        self
    }

    /// Sets the directional light angle in radians.
    #[must_use]
    pub const fn with_light_angle(mut self, angle_rad: f32) -> Self {
        self.light_angle_rad = angle_rad;
        self
    }

    /// Returns a sanitized copy with non-finite values replaced by defaults and bounded fields clamped.
    #[must_use]
    pub fn sanitized(self) -> Self {
        let d = Self::default();
        let finite_or = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
        let tint_arr = self.tint.to_array();
        let def_tint = d.tint.to_array();
        let tint = Color::from_linear(
            finite_or(tint_arr[0], def_tint[0]).clamp(0.0, 4.0),
            finite_or(tint_arr[1], def_tint[1]).clamp(0.0, 4.0),
            finite_or(tint_arr[2], def_tint[2]).clamp(0.0, 4.0),
            finite_or(tint_arr[3], def_tint[3]).clamp(0.0, 1.0),
        );
        Self {
            corner_radius: finite_or(self.corner_radius, d.corner_radius).max(0.0),
            corner_exponent: finite_or(self.corner_exponent, d.corner_exponent)
                .clamp(CORNER_EXPONENT_MIN, CORNER_EXPONENT_MAX),
            bezel_width: finite_or(self.bezel_width, d.bezel_width).max(0.0),
            bezel_height: finite_or(self.bezel_height, d.bezel_height).max(0.0),
            ior: finite_or(self.ior, d.ior).clamp(IOR_MIN, IOR_MAX),
            refract_strength: finite_or(self.refract_strength, d.refract_strength)
                .clamp(0.0, MAX_REFRACT_STRENGTH),
            dispersion: finite_or(self.dispersion, d.dispersion).clamp(0.0, MAX_DISPERSION),
            frost: finite_or(self.frost, d.frost).clamp(0.0, 1.0),
            tint,
            vibrancy: finite_or(self.vibrancy, d.vibrancy).clamp(0.0, MAX_VIBRANCY),
            specular: finite_or(self.specular, d.specular).clamp(0.0, MAX_SPECULAR),
            light_angle_rad: finite_or(self.light_angle_rad, d.light_angle_rad),
            flags: self.flags,
        }
    }

    /// Encodes all optical parameters into the 64-byte little-endian `FretMaterialInstance.payload` layout.
    ///
    /// Slot mapping (`array<vec4<u32>, 4>`):
    /// - `payload[0]`: `[corner_radius, corner_exponent, bezel_width, bezel_height]`
    /// - `payload[1]`: `[ior, refract_strength, dispersion, frost]`
    /// - `payload[2]`: `[tint.r, tint.g, tint.b, tint.a]` (linear RGBA)
    /// - `payload[3]`: `[vibrancy, specular, light_angle_rad, flags_u32_bits]`
    #[must_use]
    pub fn to_payload_bytes(self) -> [u8; 64] {
        let p = self.sanitized();
        let tint = p.tint.to_array();
        let floats: [f32; 15] = [
            p.corner_radius,
            p.corner_exponent,
            p.bezel_width,
            p.bezel_height,
            p.ior,
            p.refract_strength,
            p.dispersion,
            p.frost,
            tint[0],
            tint[1],
            tint[2],
            tint[3],
            p.vibrancy,
            p.specular,
            p.light_angle_rad,
        ];
        let mut out = [0u8; 64];
        for (i, value) in floats.into_iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&value.to_le_bytes());
        }
        out[60..64].copy_from_slice(&p.flags.to_le_bytes());
        out
    }

    /// Decodes a 64-byte little-endian payload into [`LiquidGlassParams`].
    ///
    /// Returns `None` if `bytes.len() < 64`. Non-finite float fields are replaced with
    /// [`Self::default`] values and bounded parameters are clamped into valid physical ranges.
    #[must_use]
    pub fn from_payload_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 64 {
            return None;
        }
        let read_f32 = |slot: usize| -> f32 {
            let start = slot * 4;
            let raw = [
                bytes[start],
                bytes[start + 1],
                bytes[start + 2],
                bytes[start + 3],
            ];
            f32::from_le_bytes(raw)
        };
        let flags = u32::from_le_bytes([bytes[60], bytes[61], bytes[62], bytes[63]]);
        let raw = Self {
            corner_radius: read_f32(0),
            corner_exponent: read_f32(1),
            bezel_width: read_f32(2),
            bezel_height: read_f32(3),
            ior: read_f32(4),
            refract_strength: read_f32(5),
            dispersion: read_f32(6),
            frost: read_f32(7),
            tint: Color::from_linear(read_f32(8), read_f32(9), read_f32(10), read_f32(11)),
            vibrancy: read_f32(12),
            specular: read_f32(13),
            light_angle_rad: read_f32(14),
            flags,
        };
        Some(raw.sanitized())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_round_trip_preserves_presets_and_flags() {
        let presets = [
            LiquidGlassParams::default(),
            LiquidGlassParams::clear_apple(),
            LiquidGlassParams::frosted_panel(),
            LiquidGlassParams::crystal_lens(),
            LiquidGlassParams::dark_glass(),
            LiquidGlassParams::clear_apple()
                .with_reduced_transparency(true)
                .with_increased_contrast(true)
                .with_reduced_motion(true)
                .with_corner_radius(30.0)
                .with_bezel(22.0, 12.0)
                .with_frost(0.45)
                .with_dispersion(0.24)
                .with_refract_strength(1.3)
                .with_tint(Color::from_srgb8(180, 210, 255, 80))
                .with_vibrancy(1.4)
                .with_specular(1.1)
                .with_light_angle(-1.5),
        ];
        for preset in presets {
            let bytes = preset.to_payload_bytes();
            let decoded = LiquidGlassParams::from_payload_bytes(&bytes).expect("64-byte payload");
            assert_eq!(decoded, preset.sanitized());
        }
        assert!(LiquidGlassParams::from_payload_bytes(&[0u8; 63]).is_none());
    }

    #[test]
    fn payload_decode_sanitizes_non_finite_and_out_of_range_values() {
        let mut bytes = LiquidGlassParams::default().to_payload_bytes();
        // Inject NaN into corner_exponent (slot 1), +inf into ior (slot 4), -inf into frost (slot 7).
        bytes[4..8].copy_from_slice(&f32::NAN.to_le_bytes());
        bytes[16..20].copy_from_slice(&f32::INFINITY.to_le_bytes());
        bytes[28..32].copy_from_slice(&f32::NEG_INFINITY.to_le_bytes());
        // Preserve arbitrary u32 flag bits including values that would be NaN bit patterns as f32.
        let weird_flags = 0x7fc0_0007_u32;
        bytes[60..64].copy_from_slice(&weird_flags.to_le_bytes());

        let decoded = LiquidGlassParams::from_payload_bytes(&bytes).expect("decode");
        let d = LiquidGlassParams::default();
        assert_eq!(decoded.corner_exponent, d.corner_exponent);
        assert_eq!(decoded.ior, d.ior);
        assert_eq!(decoded.frost, d.frost);
        assert_eq!(decoded.flags, weird_flags);

        let clamped = LiquidGlassParams::default()
            .with_corner_radius(-10.0)
            .with_bezel(-4.0, -2.0)
            .with_frost(2.5)
            .with_dispersion(-0.5)
            .with_refract_strength(100.0)
            .with_vibrancy(-1.0)
            .with_specular(99.0)
            .sanitized();
        assert_eq!(clamped.corner_radius, 0.0);
        assert_eq!(clamped.bezel_width, 0.0);
        assert_eq!(clamped.bezel_height, 0.0);
        assert_eq!(clamped.frost, 1.0);
        assert_eq!(clamped.dispersion, 0.0);
        assert_eq!(clamped.refract_strength, MAX_REFRACT_STRENGTH);
        assert_eq!(clamped.vibrancy, 0.0);
        assert_eq!(clamped.specular, MAX_SPECULAR);
    }

    #[test]
    fn accessibility_flag_builders_toggle_independently() {
        let p = LiquidGlassParams::default()
            .with_reduced_transparency(true)
            .with_increased_contrast(true)
            .with_reduced_motion(true);
        assert_eq!(
            p.flags,
            LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY
                | LIQUID_GLASS_FLAG_INCREASE_CONTRAST
                | LIQUID_GLASS_FLAG_REDUCE_MOTION
        );
        let p2 = p
            .with_reduced_transparency(false)
            .with_reduced_motion(false);
        assert_eq!(p2.flags, LIQUID_GLASS_FLAG_INCREASE_CONTRAST);
    }
}
