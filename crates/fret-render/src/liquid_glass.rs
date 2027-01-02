//! Physical optical parameters and payload codec for Fret's Liquid Glass material.
//!
//! [`LiquidGlassParams`] packs into a 64-byte little-endian instance payload consumed
//! directly by the GPU backdrop shader (`crates/fret-wgpu/src/liquid_glass.rs`) and
//! the software fallback (`crates/fret-cpu/src/liquid_glass.rs`).

use crate::{Color, Rect};

/// Canonical registered material name for Fret's Liquid Glass surface.
pub const LIQUID_GLASS_MATERIAL: &str = "@fret/liquid-glass";

/// Canonical host [`DataStore`](https://docs.rs/fret-data) path used to publish the live
/// renderer handle for declarative `@material("@fret/liquid-glass")` bindings.
pub const LIQUID_GLASS_HOST_PATH: &str = "fret.material.liquid_glass";

/// Byte size of the compact declarative `@material("@fret/liquid-glass", params: { ... })`
/// uniform payload (`bezel_width`, `ior`, `dispersion`, `frost`, `tint`).
pub const LIQUID_GLASS_COMPACT_PAYLOAD_BYTES: usize = 32;

/// Byte size of the full [`LiquidGlassParams`] uniform payload.
pub const LIQUID_GLASS_FULL_PAYLOAD_BYTES: usize = 64;

/// Canonical registered material name for Fret's multi-capsule morphing Liquid Glass surface.
pub const LIQUID_GLASS_MORPH_MATERIAL: &str = "@fret/liquid-glass-morph";

/// Maximum number of capsules encoded in a [`LiquidGlassMorphGroup`] uniform block.
pub const LIQUID_GLASS_MORPH_MAX_SHAPES: usize = 8;

/// Logical outward shadow apron (in dp) reserved around Liquid Glass draws for caustic contact shadows.
pub const LIQUID_GLASS_SHADOW_PADDING: f32 = 22.0;

/// Accessibility flag: render an elevated solid squircle without backdrop distortion.
pub const LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY: u32 = 1 << 0;

/// Accessibility flag: disable chromatic dispersion, boost tint opacity, and draw a crisp contrast rim.
pub const LIQUID_GLASS_FLAG_INCREASE_CONTRAST: u32 = 1 << 1;

/// Accessibility flag: lock specular light direction to the static canonical top-left angle.
pub const LIQUID_GLASS_FLAG_REDUCE_MOTION: u32 = 1 << 2;

/// Material flag: render a soft backdrop-tinted caustic contact shadow inside the 22dp shadow apron.
pub const LIQUID_GLASS_FLAG_CAUSTIC_SHADOW: u32 = 1 << 3;

/// Material flag: blend a radial center-outward dome component into the refraction gradient for
/// 3D convex volume (matching Apple Control Center / `AndroidLiquidGlass` `depthEffect`).
pub const LIQUID_GLASS_FLAG_DEPTH_EFFECT: u32 = 1 << 4;

/// Material flag: apply a subtle recessed inner glass rim shadow for physical edge depth.
pub const LIQUID_GLASS_FLAG_INNER_SHADOW: u32 = 1 << 5;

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
    /// Crystal-clear iOS 26 / macOS 26 Liquid Glass `.clear` floating pill preset:
    /// ultra-clear lens (`frost = 0.04`), full `circleMap` rim refraction (`~24dp` pull),
    /// 7-band corner-weighted spectral dispersion (`0.30`), `1.50` vibrancy, and hairline
    /// `0.5dp` additive `+45° / -135°` specular rim.
    #[must_use]
    pub fn clear_apple() -> Self {
        Self {
            corner_radius: 38.0,
            corner_exponent: 4.5,
            bezel_width: 24.0,
            bezel_height: 14.0,
            ior: 1.50,
            refract_strength: 1.75,
            dispersion: 0.30,
            frost: 0.04,
            tint: Color::from_srgb8(255, 255, 255, 16),
            vibrancy: 1.50,
            specular: 1.0,
            light_angle_rad: LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD,
            flags: LIQUID_GLASS_FLAG_CAUSTIC_SHADOW
                | LIQUID_GLASS_FLAG_DEPTH_EFFECT
                | LIQUID_GLASS_FLAG_INNER_SHADOW,
        }
    }

    /// Apple HIG `.regular` Liquid Glass preset for floating tab bars, toolbars, and
    /// Control Center chrome: crisp light diffusion (`frost = 0.88` over `6dp` blur),
    /// `circleMap` meniscus lensing (`~22dp`), `1.50` vibrancy, clean `#FAFAFA` translucent
    /// surface wash, and `0.5dp` additive `+45° / -135°` rim highlight.
    #[must_use]
    pub fn frosted_panel() -> Self {
        Self {
            corner_radius: 32.0,
            corner_exponent: 4.5,
            bezel_width: 22.0,
            bezel_height: 14.0,
            ior: 1.48,
            refract_strength: 1.65,
            dispersion: 0.16,
            frost: 0.88,
            tint: Color::from_srgb8(250, 250, 252, 68),
            vibrancy: 1.50,
            specular: 0.96,
            light_angle_rad: LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD,
            flags: LIQUID_GLASS_FLAG_CAUSTIC_SHADOW | LIQUID_GLASS_FLAG_DEPTH_EFFECT,
        }
    }

    /// Dramatic optical magnifier / lens preset: wide `circleMap` dome (`28dp`), intense
    /// `~48dp` inward refraction with 3D `depthEffect`, lush 7-band corner spectral prism
    /// (`0.45`), recessed `InnerShadow`, and zero frost.
    #[must_use]
    pub fn crystal_lens() -> Self {
        Self {
            corner_radius: 46.0,
            corner_exponent: 4.2,
            bezel_width: 28.0,
            bezel_height: 20.0,
            ior: 1.56,
            refract_strength: 2.15,
            dispersion: 0.45,
            frost: 0.0,
            tint: Color::from_srgb8(255, 255, 255, 10),
            vibrancy: 1.50,
            specular: 1.12,
            light_angle_rad: LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD,
            flags: LIQUID_GLASS_FLAG_CAUSTIC_SHADOW
                | LIQUID_GLASS_FLAG_DEPTH_EFFECT
                | LIQUID_GLASS_FLAG_INNER_SHADOW,
        }
    }

    /// Dark-mode `.regular` smoked obsidian glass preset: crisp light diffusion (`frost = 0.80`),
    /// translucent `#121218` surface wash, `circleMap` curved meniscus refraction, `1.50` vibrancy,
    /// and crisp additive `+45° / -135°` rim highlight.
    #[must_use]
    pub fn dark_glass() -> Self {
        Self {
            corner_radius: 34.0,
            corner_exponent: 4.5,
            bezel_width: 22.0,
            bezel_height: 14.0,
            ior: 1.48,
            refract_strength: 1.65,
            dispersion: 0.18,
            frost: 0.80,
            tint: Color::from_srgb8(18, 18, 24, 114),
            vibrancy: 1.50,
            specular: 0.96,
            light_angle_rad: LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD,
            flags: LIQUID_GLASS_FLAG_CAUSTIC_SHADOW | LIQUID_GLASS_FLAG_DEPTH_EFFECT,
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

    /// Sets or clears [`LIQUID_GLASS_FLAG_CAUSTIC_SHADOW`].
    #[must_use]
    pub const fn with_caustic_shadow(mut self, enabled: bool) -> Self {
        if enabled {
            self.flags |= LIQUID_GLASS_FLAG_CAUSTIC_SHADOW;
        } else {
            self.flags &= !LIQUID_GLASS_FLAG_CAUSTIC_SHADOW;
        }
        self
    }

    /// Sets or clears [`LIQUID_GLASS_FLAG_DEPTH_EFFECT`].
    #[must_use]
    pub const fn with_depth_effect(mut self, enabled: bool) -> Self {
        if enabled {
            self.flags |= LIQUID_GLASS_FLAG_DEPTH_EFFECT;
        } else {
            self.flags &= !LIQUID_GLASS_FLAG_DEPTH_EFFECT;
        }
        self
    }

    /// Sets or clears [`LIQUID_GLASS_FLAG_INNER_SHADOW`].
    #[must_use]
    pub const fn with_inner_shadow(mut self, enabled: bool) -> Self {
        if enabled {
            self.flags |= LIQUID_GLASS_FLAG_INNER_SHADOW;
        } else {
            self.flags &= !LIQUID_GLASS_FLAG_INNER_SHADOW;
        }
        self
    }

    /// Returns whether [`LIQUID_GLASS_FLAG_CAUSTIC_SHADOW`] is enabled.
    #[must_use]
    pub const fn caustic_shadow(self) -> bool {
        (self.flags & LIQUID_GLASS_FLAG_CAUSTIC_SHADOW) != 0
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

    /// Encodes the 5-field compact declarative `.fret` payload (`32` bytes):
    /// - `payload[0]`: `[bezel_width, ior, dispersion, frost]`
    /// - `payload[1]`: `[tint.r, tint.g, tint.b, tint.a]` (linear RGBA)
    #[must_use]
    pub fn to_compact_payload_bytes(self) -> [u8; LIQUID_GLASS_COMPACT_PAYLOAD_BYTES] {
        let p = self.sanitized();
        let tint = p.tint.to_array();
        let floats: [f32; 8] = [
            p.bezel_width,
            p.ior,
            p.dispersion,
            p.frost,
            tint[0],
            tint[1],
            tint[2],
            tint[3],
        ];
        let mut out = [0u8; LIQUID_GLASS_COMPACT_PAYLOAD_BYTES];
        for (i, value) in floats.into_iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&value.to_le_bytes());
        }
        out
    }

    /// Decodes a declarative `@material("@fret/liquid-glass")` payload of `0`, `32`, or `64` bytes:
    /// - `< 32` bytes (parameterless): [`Self::clear_apple`] defaults.
    /// - `32..64` bytes (compact 5-field record): [`Self::clear_apple`] with `bezel_width`, `ior`,
    ///   `dispersion`, `frost`, and `tint` overridden.
    /// - `>= 64` bytes (full record): [`Self::from_payload_bytes`].
    #[must_use]
    pub fn from_declarative_payload(bytes: &[u8]) -> Self {
        if bytes.len() >= LIQUID_GLASS_FULL_PAYLOAD_BYTES {
            return Self::from_payload_bytes(bytes).unwrap_or_else(Self::clear_apple);
        }
        if bytes.len() >= LIQUID_GLASS_COMPACT_PAYLOAD_BYTES {
            let read_f32 = |slot: usize| -> f32 {
                let start = slot * 4;
                f32::from_le_bytes([
                    bytes[start],
                    bytes[start + 1],
                    bytes[start + 2],
                    bytes[start + 3],
                ])
            };
            let mut params = Self::clear_apple();
            params.bezel_width = read_f32(0);
            params.ior = read_f32(1);
            params.dispersion = read_f32(2);
            params.frost = read_f32(3);
            params.tint = Color::from_linear(read_f32(4), read_f32(5), read_f32(6), read_f32(7));
            return params.sanitized();
        }
        Self::clear_apple()
    }
}

/// A single superellipse capsule participating in a [`LiquidGlassMorphGroup`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct LiquidGlassCapsule {
    /// Logical bounds of the capsule in surface coordinates.
    pub bounds: Rect,
    /// Outer corner radius in logical pixels.
    pub corner_radius: f32,
    /// Superellipse corner exponent in `[2.0, 6.0]` (default `4.5` for G2 squircles).
    pub corner_exponent: f32,
}

impl Default for LiquidGlassCapsule {
    fn default() -> Self {
        Self {
            bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
            corner_radius: 0.0,
            corner_exponent: 4.5,
        }
    }
}

impl LiquidGlassCapsule {
    /// Creates a new morph capsule from logical `bounds`, `corner_radius`, and `corner_exponent`.
    #[must_use]
    pub const fn new(bounds: Rect, corner_radius: f32, corner_exponent: f32) -> Self {
        Self {
            bounds,
            corner_radius,
            corner_exponent,
        }
    }
}

/// Multi-capsule group blended by exact polynomial smooth-minimum (`smin`) into a single
/// continuous Liquid Glass body.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct LiquidGlassMorphGroup {
    /// Capsules participating in the morph group (up to [`LIQUID_GLASS_MORPH_MAX_SHAPES`] encoded).
    pub shapes: Vec<LiquidGlassCapsule>,
    /// Polynomial smooth-minimum blend radius `k` in logical pixels (`>= 0.0`).
    pub smooth_k: f32,
}

impl LiquidGlassMorphGroup {
    /// Creates an empty morph group with polynomial smooth-minimum radius `smooth_k` (in logical dp).
    #[must_use]
    pub fn new(smooth_k: f32) -> Self {
        let smooth_k = if smooth_k.is_finite() {
            smooth_k.max(0.0)
        } else {
            0.0
        };
        Self {
            shapes: Vec::new(),
            smooth_k,
        }
    }

    /// Appends a [`LiquidGlassCapsule`] to the morph group.
    #[must_use]
    pub fn with_capsule(mut self, capsule: LiquidGlassCapsule) -> Self {
        self.shapes.push(capsule);
        self
    }

    /// Computes the bounding rectangle covering all active capsules (up to
    /// [`LIQUID_GLASS_MORPH_MAX_SHAPES`]), expanded by `smooth_k * 0.5` on every side so the
    /// draw quad covers any molten liquid bridge cleanly.
    ///
    /// Returns `None` if `self.shapes` is empty.
    #[must_use]
    pub fn bounding_rect(&self) -> Option<Rect> {
        let active = self.shapes.iter().take(LIQUID_GLASS_MORPH_MAX_SHAPES);
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut any = false;
        for shape in active {
            let x = if shape.bounds.x.is_finite() {
                shape.bounds.x
            } else {
                0.0
            };
            let y = if shape.bounds.y.is_finite() {
                shape.bounds.y
            } else {
                0.0
            };
            let w = if shape.bounds.width.is_finite() {
                shape.bounds.width.max(0.0)
            } else {
                0.0
            };
            let h = if shape.bounds.height.is_finite() {
                shape.bounds.height.max(0.0)
            } else {
                0.0
            };
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x + w);
            max_y = max_y.max(y + h);
            any = true;
        }
        if !any {
            return None;
        }
        let expand = if self.smooth_k.is_finite() {
            self.smooth_k.max(0.0) * 0.5
        } else {
            0.0
        };
        Some(Rect::new(
            min_x - expand,
            min_y - expand,
            (max_x - min_x) + 2.0 * expand,
            (max_y - min_y) + 2.0 * expand,
        ))
    }

    /// Encodes this morph group into the 272-byte little-endian Group 2 uniform layout.
    ///
    /// Layout:
    /// - Bytes `0..16`: `[count_u32 (<= 8), smooth_k.to_bits(), 0u32, 0u32]`
    /// - For `i in 0..8` (bytes `16 + i * 32 .. 16 + (i + 1) * 32`):
    ///   - `vec4<f32>` #0: `[center_x, center_y, half_w, half_h]`
    ///   - `vec4<f32>` #1: `[clamped_radius, clamped_exponent, 0.0, 0.0]`
    #[must_use]
    pub fn to_uniform_bytes(&self) -> [u8; 272] {
        let mut out = [0u8; 272];
        let count = self.shapes.len().min(LIQUID_GLASS_MORPH_MAX_SHAPES) as u32;
        let smooth_k = if self.smooth_k.is_finite() {
            self.smooth_k.max(0.0)
        } else {
            0.0
        };
        out[0..4].copy_from_slice(&count.to_le_bytes());
        out[4..8].copy_from_slice(&smooth_k.to_bits().to_le_bytes());
        // Bytes 8..16 stay 0u32.

        for (i, shape) in self
            .shapes
            .iter()
            .take(LIQUID_GLASS_MORPH_MAX_SHAPES)
            .enumerate()
        {
            let half_w = if shape.bounds.width.is_finite() {
                (shape.bounds.width * 0.5).max(1e-4)
            } else {
                1e-4
            };
            let half_h = if shape.bounds.height.is_finite() {
                (shape.bounds.height * 0.5).max(1e-4)
            } else {
                1e-4
            };
            let x = if shape.bounds.x.is_finite() {
                shape.bounds.x
            } else {
                0.0
            };
            let y = if shape.bounds.y.is_finite() {
                shape.bounds.y
            } else {
                0.0
            };
            let center_x = x + half_w;
            let center_y = y + half_h;
            let min_half = half_w.min(half_h);
            let clamped_radius = if shape.corner_radius.is_finite() {
                shape.corner_radius.clamp(0.0, min_half)
            } else {
                0.0
            };
            let clamped_exponent = if shape.corner_exponent.is_finite() {
                shape
                    .corner_exponent
                    .clamp(CORNER_EXPONENT_MIN, CORNER_EXPONENT_MAX)
            } else {
                4.5
            };
            let base = 16 + i * 32;
            let vals = [
                center_x,
                center_y,
                half_w,
                half_h,
                clamped_radius,
                clamped_exponent,
                0.0,
                0.0,
            ];
            for (slot, val) in vals.into_iter().enumerate() {
                let off = base + slot * 4;
                out[off..off + 4].copy_from_slice(&val.to_le_bytes());
            }
        }
        out
    }
}

/// Evaluates the exact continuous superellipse signed distance and outward unit gradient
/// for a rounded rectangle at `point`.
#[must_use]
pub fn eval_superellipse_sdf(
    point: [f32; 2],
    bounds: Rect,
    radius: f32,
    exponent: f32,
) -> (f32, [f32; 2]) {
    let half_w = if bounds.width.is_finite() {
        (bounds.width * 0.5).max(1e-4)
    } else {
        1e-4
    };
    let half_h = if bounds.height.is_finite() {
        (bounds.height * 0.5).max(1e-4)
    } else {
        1e-4
    };
    let center_x = if bounds.x.is_finite() {
        bounds.x + half_w
    } else {
        half_w
    };
    let center_y = if bounds.y.is_finite() {
        bounds.y + half_h
    } else {
        half_h
    };
    let p = [point[0] - center_x, point[1] - center_y];
    let min_half = half_w.min(half_h);
    let r = if radius.is_finite() {
        radius.clamp(0.0, min_half)
    } else {
        0.0
    };
    let exp = if exponent.is_finite() {
        exponent.clamp(CORNER_EXPONENT_MIN, CORNER_EXPONENT_MAX)
    } else {
        4.5
    };

    let q = [p[0].abs() - half_w + r, p[1].abs() - half_h + r];
    let signs = [
        if p[0] >= 0.0 { 1.0 } else { -1.0 },
        if p[1] >= 0.0 { 1.0 } else { -1.0 },
    ];
    if exp > 2.0 && r > 0.0 && q[0] > 0.0 && q[1] > 0.0 {
        let span = q[0].max(q[1]);
        let unit = [q[0] / span, q[1] / span];
        let norm = (unit[0].powf(exp) + unit[1].powf(exp)).powf(1.0 / exp);
        let grad = [
            (unit[0] / norm).powf(exp - 1.0),
            (unit[1] / norm).powf(exp - 1.0),
        ];
        let mag = (grad[0] * grad[0] + grad[1] * grad[1]).sqrt().max(1e-20);
        let dist = (span * norm - r) / mag;
        let normal = [(grad[0] / mag) * signs[0], (grad[1] / mag) * signs[1]];
        (dist, normal)
    } else {
        let outside = [q[0].max(0.0), q[1].max(0.0)];
        let outer_dist = (outside[0] * outside[0] + outside[1] * outside[1]).sqrt();
        let dist = outer_dist + q[0].max(q[1]).min(0.0) - r;
        let n = if outer_dist > 0.0 {
            [outside[0] / outer_dist, outside[1] / outer_dist]
        } else if q[0] > q[1] {
            [1.0, 0.0]
        } else {
            [0.0, 1.0]
        };
        (dist, [n[0] * signs[0], n[1] * signs[1]])
    }
}

/// Evaluates the exact polynomial smooth-minimum (`smin`) signed distance, unnormalized
/// analytic gradient, and blended `min_half` radius across all capsules in `group`
/// (up to [`LIQUID_GLASS_MORPH_MAX_SHAPES`]) in a single pass.
///
/// Returns `(f32::INFINITY, [0.0, -1.0], 1.0)` when `group.shapes` is empty.
#[must_use]
pub fn eval_morph_sdf_with_min_half(
    point: [f32; 2],
    group: &LiquidGlassMorphGroup,
) -> (f32, [f32; 2], f32) {
    let mut iter = group.shapes.iter().take(LIQUID_GLASS_MORPH_MAX_SHAPES);
    let Some(first) = iter.next() else {
        return (f32::INFINITY, [0.0, -1.0], 1.0);
    };
    let k = if group.smooth_k.is_finite() {
        group.smooth_k.max(0.0)
    } else {
        0.0
    };
    let (mut d_acc, mut g_acc) = eval_superellipse_sdf(
        point,
        first.bounds,
        first.corner_radius,
        first.corner_exponent,
    );
    let mut min_half_acc = (first.bounds.width * 0.5)
        .min(first.bounds.height * 0.5)
        .max(1e-4);

    for shape in iter {
        let (d2, g2) = eval_superellipse_sdf(
            point,
            shape.bounds,
            shape.corner_radius,
            shape.corner_exponent,
        );
        let cap_min_half = (shape.bounds.width * 0.5)
            .min(shape.bounds.height * 0.5)
            .max(1e-4);
        if k > 1e-5 {
            let h = (k - (d_acc - d2).abs()).max(0.0) / k;
            let w = if d_acc < d2 { 1.0 - 0.5 * h } else { 0.5 * h };
            d_acc = d_acc.min(d2) - 0.25 * k * h * h;
            g_acc = [
                g_acc[0] * w + g2[0] * (1.0 - w),
                g_acc[1] * w + g2[1] * (1.0 - w),
            ];
            min_half_acc = min_half_acc * w + cap_min_half * (1.0 - w);
        } else if d2 < d_acc {
            d_acc = d2;
            g_acc = g2;
            min_half_acc = cap_min_half;
        }
    }
    (d_acc, g_acc, min_half_acc)
}

/// Evaluates the exact polynomial smooth-minimum (`smin`) signed distance and unnormalized
/// analytic gradient across all capsules in `group` (up to [`LIQUID_GLASS_MORPH_MAX_SHAPES`]).
///
/// The raw gradient magnitude naturally approaches `0` at interior molten-bridge saddle points,
/// enabling C1-smooth bevel slope attenuation without creases. Returns `(f32::INFINITY, [0.0, -1.0])`
/// when `group.shapes` is empty.
#[must_use]
pub fn eval_morph_sdf_raw(point: [f32; 2], group: &LiquidGlassMorphGroup) -> (f32, [f32; 2]) {
    let (d_acc, g_acc, _) = eval_morph_sdf_with_min_half(point, group);
    (d_acc, g_acc)
}

/// Evaluates the exact polynomial smooth-minimum (`smin`) signed distance and analytic unit
/// outward gradient across all capsules in `group` (up to [`LIQUID_GLASS_MORPH_MAX_SHAPES`]).
///
/// Returns `(f32::INFINITY, [0.0, -1.0])` when `group.shapes` is empty.
#[must_use]
pub fn eval_morph_sdf(point: [f32; 2], group: &LiquidGlassMorphGroup) -> (f32, [f32; 2]) {
    let (d_acc, g_acc) = eval_morph_sdf_raw(point, group);
    let len = (g_acc[0] * g_acc[0] + g_acc[1] * g_acc[1]).sqrt();
    let normal = if len > 1e-6 {
        [g_acc[0] / len, g_acc[1] / len]
    } else {
        [0.0, -1.0]
    };
    (d_acc, normal)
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
    fn declarative_payload_decodes_parameterless_compact_and_full_layouts() {
        assert_eq!(
            LiquidGlassParams::from_declarative_payload(&[]),
            LiquidGlassParams::clear_apple()
        );

        let custom = LiquidGlassParams::clear_apple()
            .with_bezel(28.0, 14.0)
            .with_dispersion(0.42)
            .with_frost(0.22)
            .with_tint(Color::from_srgb8(160, 210, 255, 72));
        let compact = custom.to_compact_payload_bytes();
        let decoded_compact = LiquidGlassParams::from_declarative_payload(&compact);
        assert_eq!(decoded_compact.bezel_width, 28.0);
        assert_eq!(decoded_compact.ior, custom.ior);
        assert_eq!(decoded_compact.dispersion, 0.42);
        assert_eq!(decoded_compact.frost, 0.22);
        assert_eq!(decoded_compact.tint, custom.tint);
        // Unspecified fields retain clear_apple() defaults.
        assert_eq!(
            decoded_compact.corner_radius,
            LiquidGlassParams::clear_apple().corner_radius
        );
        assert_eq!(
            decoded_compact.flags,
            LiquidGlassParams::clear_apple().flags
        );

        let full = LiquidGlassParams::dark_glass().to_payload_bytes();
        assert_eq!(
            LiquidGlassParams::from_declarative_payload(&full),
            LiquidGlassParams::dark_glass().sanitized()
        );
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
        assert!(!p2.caustic_shadow());

        let p3 = p2.with_caustic_shadow(true);
        assert!(p3.caustic_shadow());
        assert_eq!(
            p3.flags,
            LIQUID_GLASS_FLAG_INCREASE_CONTRAST | LIQUID_GLASS_FLAG_CAUSTIC_SHADOW
        );
        assert!(!LiquidGlassParams::default().caustic_shadow());
        assert!(LiquidGlassParams::clear_apple().caustic_shadow());
        assert!(LiquidGlassParams::frosted_panel().caustic_shadow());
        assert!(LiquidGlassParams::crystal_lens().caustic_shadow());
        assert!(LiquidGlassParams::dark_glass().caustic_shadow());
    }

    #[test]
    fn morph_group_uniform_encoding_and_bounding_rect() {
        let empty = LiquidGlassMorphGroup::new(24.0);
        assert_eq!(empty.bounding_rect(), None);
        let empty_bytes = empty.to_uniform_bytes();
        assert_eq!(u32::from_le_bytes(empty_bytes[0..4].try_into().unwrap()), 0);
        assert_eq!(
            f32::from_le_bytes(empty_bytes[4..8].try_into().unwrap()),
            24.0
        );

        let mut group = LiquidGlassMorphGroup::new(20.0);
        for i in 0..10 {
            group = group.with_capsule(LiquidGlassCapsule::new(
                Rect::new(i as f32 * 50.0, 10.0, 40.0, 30.0),
                99.0, // clamped to min_half = 15.0
                9.0,  // clamped to 6.0
            ));
        }
        let bytes = group.to_uniform_bytes();
        // Count clamped to LIQUID_GLASS_MORPH_MAX_SHAPES (8).
        assert_eq!(
            u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
            LIQUID_GLASS_MORPH_MAX_SHAPES as u32
        );
        assert_eq!(f32::from_le_bytes(bytes[4..8].try_into().unwrap()), 20.0);
        // Check capsule 0 encoding: bounds (0, 10, 40, 30) -> center (20, 25), half (20, 15).
        let read_f32 = |off: usize| f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        assert_eq!(read_f32(16), 20.0);
        assert_eq!(read_f32(20), 25.0);
        assert_eq!(read_f32(24), 20.0);
        assert_eq!(read_f32(28), 15.0);
        assert_eq!(read_f32(32), 15.0);
        assert_eq!(read_f32(36), 6.0);
        assert_eq!(read_f32(40), 0.0);
        assert_eq!(read_f32(44), 0.0);

        // Bounding rect spans capsules 0..8 ([0..390, 10..40]) expanded by smooth_k * 0.5 = 10.0.
        let bounds = group.bounding_rect().expect("non-empty group");
        assert_eq!(bounds, Rect::new(-10.0, 0.0, 410.0, 50.0));
    }

    #[test]
    fn morph_sdf_fuses_adjacent_capsules_and_matches_finite_difference_gradient() {
        let left = LiquidGlassCapsule::new(Rect::new(0.0, 0.0, 80.0, 60.0), 24.0, 4.5);
        let right_near = LiquidGlassCapsule::new(Rect::new(92.0, 0.0, 80.0, 60.0), 24.0, 4.5);
        // Gap is 12dp; smooth_k = 36dp -> d1 = d2 = 6dp at midpoint (86, 30),
        // so smin = 6 - 0.25 * 36 * 1^2 = -3.0 < 0 (continuous liquid bridge!).
        let fused = LiquidGlassMorphGroup::new(36.0)
            .with_capsule(left)
            .with_capsule(right_near);
        let (d_mid, g_mid) = eval_morph_sdf([86.0, 30.0], &fused);
        assert!(
            (d_mid - (-3.0)).abs() < 1e-4,
            "expected exact fused midpoint d = -3.0, got {d_mid}"
        );
        assert!(
            g_mid[0].is_finite() && g_mid[1].is_finite(),
            "saddle gradient must stay finite, got {g_mid:?}"
        );

        // Separated beyond smooth_k: right starts at x = 140 -> gap = 60dp, midpoint x = 110 -> d1 = d2 = 30.
        // smin = 30 - 9 = 21 > 0 (cleanly split!).
        let right_far = LiquidGlassCapsule::new(Rect::new(140.0, 0.0, 80.0, 60.0), 24.0, 4.5);
        let split = LiquidGlassMorphGroup::new(36.0)
            .with_capsule(left)
            .with_capsule(right_far);
        let (d_split, _) = eval_morph_sdf([110.0, 30.0], &split);
        assert!(
            d_split > 15.0,
            "separated capsules must leave positive distance at midpoint, got {d_split}"
        );

        // Verify exact Euclidean capsule (exponent = 2.0) analytic gradient matches central
        // finite differences across the molten bridge to > 0.9999.
        let left_euc = LiquidGlassCapsule::new(Rect::new(0.0, 0.0, 80.0, 60.0), 24.0, 2.0);
        let right_euc = LiquidGlassCapsule::new(Rect::new(92.0, 0.0, 80.0, 60.0), 24.0, 2.0);
        let fused_euc = LiquidGlassMorphGroup::new(36.0)
            .with_capsule(left_euc)
            .with_capsule(right_euc);
        let eps = 1e-3_f32;
        let sample_pts = [[86.0, 10.0], [82.0, 8.0], [72.0, 3.0], [168.0, 56.0]];
        for pt in sample_pts {
            let (_, g_ana) = eval_morph_sdf(pt, &fused_euc);
            let dx = (eval_morph_sdf([pt[0] + eps, pt[1]], &fused_euc).0
                - eval_morph_sdf([pt[0] - eps, pt[1]], &fused_euc).0)
                / (2.0 * eps);
            let dy = (eval_morph_sdf([pt[0], pt[1] + eps], &fused_euc).0
                - eval_morph_sdf([pt[0], pt[1] - eps], &fused_euc).0)
                / (2.0 * eps);
            let len = (dx * dx + dy * dy).sqrt();
            let g_fd = [dx / len, dy / len];
            let dot = g_ana[0] * g_fd[0] + g_ana[1] * g_fd[1];
            assert!(
                dot > 0.9999,
                "Euclidean morph analytic gradient {g_ana:?} must match finite-diff {g_fd:?} at {pt:?} (dot={dot})"
            );
        }

        // Verify G2 superellipse (exponent = 4.5) analytic gradient closely tracks finite diff
        // on the fused contour as well.
        for pt in [[86.0, 10.0], [72.0, 3.0], [168.0, 56.0]] {
            let (_, g_ana) = eval_morph_sdf(pt, &fused);
            let dx = (eval_morph_sdf([pt[0] + eps, pt[1]], &fused).0
                - eval_morph_sdf([pt[0] - eps, pt[1]], &fused).0)
                / (2.0 * eps);
            let dy = (eval_morph_sdf([pt[0], pt[1] + eps], &fused).0
                - eval_morph_sdf([pt[0], pt[1] - eps], &fused).0)
                / (2.0 * eps);
            let len = (dx * dx + dy * dy).sqrt();
            let g_fd = [dx / len, dy / len];
            let dot = g_ana[0] * g_fd[0] + g_ana[1] * g_fd[1];
            assert!(
                dot > 0.985,
                "superellipse morph analytic gradient {g_ana:?} must track finite-diff {g_fd:?} at {pt:?} (dot={dot})"
            );
        }
    }
}
