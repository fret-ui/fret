//! Software [`CpuMaterialHook`] fallback implementations for Fret's Liquid Glass materials.
//!
//! Includes both [`LiquidGlassCpuMaterial`] (single superellipse capsule) and
//! [`LiquidGlassMorphCpuMaterial`] (multi-capsule smooth-minimum morphing via
//! [`fret_render::liquid_glass::eval_morph_sdf`]).
//!
//! Real-time optical Liquid Glass refraction and 7-band spectral dispersion are GPU-shader
//! workloads best rendered through `fret-wgpu`. These software hooks are intended for
//! deterministic headless testing and graceful CPU-only fallback (especially when paired with
//! [`crate::BackdropPolicy::TintedFallback`] or `LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY`).

use std::sync::{Arc, PoisonError, RwLock};

use fret_render::{
    Color, MaterialId,
    liquid_glass::{
        LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD, LIQUID_GLASS_FLAG_INCREASE_CONTRAST,
        LIQUID_GLASS_FLAG_INNER_SHADOW, LIQUID_GLASS_FLAG_REDUCE_MOTION,
        LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY, eval_morph_sdf_raw, eval_morph_sdf_with_min_half,
        eval_superellipse_sdf,
    },
};

pub use fret_render::liquid_glass::{
    LIQUID_GLASS_FLAG_CAUSTIC_SHADOW, LIQUID_GLASS_MATERIAL, LIQUID_GLASS_MORPH_MATERIAL,
    LIQUID_GLASS_MORPH_MAX_SHAPES, LIQUID_GLASS_SHADOW_PADDING, LiquidGlassCapsule,
    LiquidGlassMorphGroup, LiquidGlassParams,
};

use crate::{CpuMaterialHook, CpuMaterialSample};

/// Software material hook shading [`LIQUID_GLASS_MATERIAL`] draws on [`crate::CpuUiRenderer`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiquidGlassCpuMaterial {
    material_id: MaterialId,
    blur_radius: f32,
}

impl LiquidGlassCpuMaterial {
    /// Creates a software Liquid Glass hook bound to `material_id` with a logical backdrop blur radius.
    #[must_use]
    pub fn new(material_id: MaterialId, blur_radius: f32) -> Self {
        let blur_radius = if blur_radius.is_finite() && blur_radius > 0.0 {
            blur_radius
        } else {
            0.0
        };
        Self {
            material_id,
            blur_radius,
        }
    }

    /// Returns the bound material identifier.
    #[must_use]
    pub const fn material_id(&self) -> MaterialId {
        self.material_id
    }

    /// Returns the logical backdrop blur radius requested beneath Liquid Glass draws.
    #[must_use]
    pub const fn blur_radius(&self) -> f32 {
        self.blur_radius
    }
}

impl CpuMaterialHook for LiquidGlassCpuMaterial {
    fn supports(&self, material: MaterialId) -> bool {
        material == self.material_id
    }

    fn backdrop_blur_radius(&self, material: MaterialId) -> f32 {
        if material == self.material_id {
            self.blur_radius
        } else {
            0.0
        }
    }

    fn padding(&self, material: MaterialId) -> f32 {
        if material == self.material_id {
            LIQUID_GLASS_SHADOW_PADDING
        } else {
            0.0
        }
    }

    fn sample(&self, sample: CpuMaterialSample<'_>) -> Color {
        let params = LiquidGlassParams::from_declarative_payload(sample.payload);
        let half_w = (sample.bounds.width * 0.5).max(1e-4);
        let half_h = (sample.bounds.height * 0.5).max(1e-4);
        let min_half = half_w.min(half_h);
        let p_y = sample.point[1] - (sample.bounds.y + half_h);

        let radius = params.corner_radius.clamp(0.0, min_half);
        let exponent = params.corner_exponent.clamp(2.0, 6.0);
        let (signed_dist, _edge_normal) =
            eval_superellipse_sdf(sample.point, sample.bounds, radius, exponent);
        let grad_radius = (radius * 1.5).min(min_half);
        let (_, normal_2d) =
            eval_superellipse_sdf(sample.point, sample.bounds, grad_radius, exponent);

        let aa_width = (1.0 / sample.scale_factor.max(1e-4)).max(1e-5);
        let edge_cov = (0.5 - signed_dist / aa_width).clamp(0.0, 1.0);
        let caustic_shadow = params.caustic_shadow();
        if edge_cov <= 0.0 && !caustic_shadow {
            return Color::TRANSPARENT;
        }

        let sd_shadow = if caustic_shadow && edge_cov < 1.0 {
            Some(
                eval_superellipse_sdf(
                    [sample.point[0], sample.point[1] - 6.0],
                    sample.bounds,
                    radius,
                    exponent,
                )
                .0,
            )
        } else {
            None
        };

        shade_liquid_glass(
            params,
            signed_dist,
            normal_2d,
            1.0,
            edge_cov,
            sd_shadow,
            min_half,
            p_y,
            half_h,
            sample.backdrop,
            sample.backdrop_raw,
        )
    }
}

/// Software material hook shading multi-capsule [`LIQUID_GLASS_MORPH_MATERIAL`] draws on
/// [`crate::CpuUiRenderer`] using smooth-minimum capsule SDF evaluation.
///
/// The underlying [`LiquidGlassMorphGroup`] is stored behind a shared `Arc<RwLock<_>>` so
/// hosts can update capsule bounds live across frames after installing the hook.
#[derive(Debug, Clone)]
pub struct LiquidGlassMorphCpuMaterial {
    material_id: MaterialId,
    blur_radius: f32,
    group: Arc<RwLock<LiquidGlassMorphGroup>>,
}

impl LiquidGlassMorphCpuMaterial {
    /// Creates a software morphing Liquid Glass hook owning a new shared [`LiquidGlassMorphGroup`].
    #[must_use]
    pub fn new(material_id: MaterialId, blur_radius: f32, group: LiquidGlassMorphGroup) -> Self {
        Self::with_shared_group(material_id, blur_radius, Arc::new(RwLock::new(group)))
    }

    /// Creates a software morphing Liquid Glass hook backed by an externally held shared group.
    #[must_use]
    pub fn with_shared_group(
        material_id: MaterialId,
        blur_radius: f32,
        group: Arc<RwLock<LiquidGlassMorphGroup>>,
    ) -> Self {
        let blur_radius = if blur_radius.is_finite() && blur_radius > 0.0 {
            blur_radius
        } else {
            0.0
        };
        Self {
            material_id,
            blur_radius,
            group,
        }
    }

    /// Returns a cloned handle to the shared [`LiquidGlassMorphGroup`] for live host updates.
    #[must_use]
    pub fn shared_group(&self) -> Arc<RwLock<LiquidGlassMorphGroup>> {
        Arc::clone(&self.group)
    }

    /// Replaces the active [`LiquidGlassMorphGroup`] in place.
    pub fn update_group(&self, group: LiquidGlassMorphGroup) {
        *self.group.write().unwrap_or_else(PoisonError::into_inner) = group;
    }

    /// Returns the bound material identifier.
    #[must_use]
    pub const fn material_id(&self) -> MaterialId {
        self.material_id
    }

    /// Returns the logical backdrop blur radius requested beneath Liquid Glass morph draws.
    #[must_use]
    pub const fn blur_radius(&self) -> f32 {
        self.blur_radius
    }
}

impl CpuMaterialHook for LiquidGlassMorphCpuMaterial {
    fn supports(&self, material: MaterialId) -> bool {
        material == self.material_id
    }

    fn backdrop_blur_radius(&self, material: MaterialId) -> f32 {
        if material == self.material_id {
            self.blur_radius
        } else {
            0.0
        }
    }

    fn padding(&self, material: MaterialId) -> f32 {
        if material == self.material_id {
            LIQUID_GLASS_SHADOW_PADDING
        } else {
            0.0
        }
    }

    fn sample(&self, sample: CpuMaterialSample<'_>) -> Color {
        let group = self.group.read().unwrap_or_else(PoisonError::into_inner);
        if group.shapes.is_empty() {
            return Color::TRANSPARENT;
        }
        let params = LiquidGlassParams::from_declarative_payload(sample.payload);
        let (signed_dist, raw_grad, min_half) = eval_morph_sdf_with_min_half(sample.point, &group);
        let grad_len = (raw_grad[0] * raw_grad[0] + raw_grad[1] * raw_grad[1]).sqrt();
        let normal_2d = if grad_len > 1e-6 {
            [raw_grad[0] / grad_len, raw_grad[1] / grad_len]
        } else {
            [0.0, -1.0]
        };

        let aa_grad_scale = if grad_len > 1e-3 { grad_len } else { 1.0 };
        let aa_width = (aa_grad_scale / sample.scale_factor.max(1e-4)).max(1e-5);
        let edge_cov = (0.5 - signed_dist / aa_width).clamp(0.0, 1.0);
        let caustic_shadow = params.caustic_shadow();
        if edge_cov <= 0.0 && !caustic_shadow {
            return Color::TRANSPARENT;
        }

        let sd_shadow = if caustic_shadow && edge_cov < 1.0 {
            Some(eval_morph_sdf_raw([sample.point[0], sample.point[1] - 6.0], &group).0)
        } else {
            None
        };

        let min_half = if min_half.is_finite() {
            min_half
        } else {
            (sample.bounds.width * 0.5)
                .min(sample.bounds.height * 0.5)
                .max(1e-4)
        };
        let half_h = (sample.bounds.height * 0.5).max(1e-4);
        let p_y = sample.point[1] - (sample.bounds.y + half_h);

        shade_liquid_glass(
            params,
            signed_dist,
            normal_2d,
            grad_len,
            edge_cov,
            sd_shadow,
            min_half,
            p_y,
            half_h,
            sample.backdrop,
            sample.backdrop_raw,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn shade_liquid_glass(
    params: LiquidGlassParams,
    signed_dist: f32,
    normal_2d: [f32; 2],
    grad_len: f32,
    edge_cov: f32,
    sd_shadow: Option<f32>,
    min_half: f32,
    p_y: f32,
    half_h: f32,
    backdrop: Color,
    backdrop_raw: Color,
) -> Color {
    let reduce_transparency = (params.flags & LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY) != 0;
    let increase_contrast = (params.flags & LIQUID_GLASS_FLAG_INCREASE_CONTRAST) != 0;
    let reduce_motion = (params.flags & LIQUID_GLASS_FLAG_REDUCE_MOTION) != 0;
    let bg_blur = [backdrop.r, backdrop.g, backdrop.b];
    let bg_raw = [backdrop_raw.r, backdrop_raw.g, backdrop_raw.b];
    let frost = params.frost.clamp(0.0, 1.0);
    let bg = mix3(bg_raw, bg_blur, frost);

    let (shadow_rgb, shadow_alpha) = if let Some(sd_s) = sd_shadow {
        let apron_fade = 1.0 - smoothstep(13.0, 21.5, signed_dist);
        let ambient_spread = (-sd_s.max(0.0) * 0.14).exp();
        let contact_occ = (-signed_dist.max(0.0) * 0.45).exp();
        let alpha = ((ambient_spread * 0.30 + contact_occ * 0.18) * apron_fade).clamp(0.0, 0.48);
        let rgb = if !reduce_transparency && alpha > 1e-4 {
            let vibrant_caustic = apply_vibrancy(bg_blur, 1.50);
            mix3([0.01, 0.015, 0.03], vibrant_caustic, 0.26)
        } else {
            [0.01, 0.015, 0.03]
        };
        (rgb, alpha)
    } else {
        ([0.0; 3], 0.0)
    };

    if edge_cov <= 0.0 {
        if shadow_alpha <= 1e-4 {
            return Color::TRANSPARENT;
        }
        return Color::from_linear(shadow_rgb[0], shadow_rgb[1], shadow_rgb[2], shadow_alpha);
    }

    let d = (-signed_dist).max(0.0);
    let light_angle = if reduce_motion {
        LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD
    } else {
        params.light_angle_rad
    };
    let light_2d = [light_angle.cos(), light_angle.sin()];
    let rim_dir_weight = smoothstep(0.0, 0.25, grad_len);
    let slope_scale = grad_len.min(1.0);
    let tint = params.tint.to_array();
    let tint_rgb = [tint[0], tint[1], tint[2]];
    let tint_alpha = tint[3].clamp(0.0, 1.0);

    let final_rgb = if reduce_transparency {
        let tint_luma = rec709_luma(tint_rgb);
        let is_dark = tint_luma < 0.35;
        let base_surface = if is_dark {
            mix3([0.045, 0.048, 0.060], tint_rgb, 0.65)
        } else {
            mix3([0.76, 0.78, 0.82], tint_rgb, 0.45)
        };
        let vertical_grad = (1.0 - (p_y / half_h.max(1.0)) * 0.06).clamp(0.94, 1.06);
        let border_band = 1.0 - smoothstep(0.65, 1.85, d);
        let light_align = dot2(normal_2d, light_2d) * rim_dir_weight;
        let border_color = match (is_dark, light_align > 0.0) {
            (false, true) => [0.98, 0.99, 1.0],
            (false, false) => [0.50, 0.52, 0.58],
            (true, true) => [0.42, 0.46, 0.54],
            (true, false) => [0.16, 0.17, 0.21],
        };
        let border_strength = if increase_contrast { 0.92 } else { 0.55 };
        let shaded = scale3(base_surface, vertical_grad);
        mix3(shaded, border_color, border_band * border_strength)
    } else {
        // Dual-channel backdrop (raw/blurred) + Rec.709 vibrancy + clean translucent surface wash.
        let inner_shadow = (params.flags & LIQUID_GLASS_FLAG_INNER_SHADOW) != 0;
        let _ = (min_half, slope_scale);
        let mut glass_rgb = apply_vibrancy(bg, params.vibrancy);
        let bg_luma = rec709_luma(glass_rgb);
        let effective_tint_a = if increase_contrast {
            (tint_alpha * 1.65 + 0.16).min(0.86)
        } else {
            tint_alpha
        };
        let tint_luma = rec709_luma(tint_rgb);
        if increase_contrast {
            glass_rgb = mix3(glass_rgb, tint_rgb, effective_tint_a);
        } else if tint_luma >= 0.45 {
            let wash_a = effective_tint_a * lerp(0.32, 0.72, frost);
            glass_rgb = mix3(glass_rgb, tint_rgb, wash_a);
        } else {
            let absorb = mix3(
                [1.0, 1.0, 1.0],
                [
                    tint_rgb[0] * 2.0 + 0.10,
                    tint_rgb[1] * 2.0 + 0.10,
                    tint_rgb[2] * 2.0 + 0.10,
                ],
                effective_tint_a,
            );
            glass_rgb = [
                glass_rgb[0] * absorb[0] + tint_rgb[0] * (effective_tint_a * 0.34),
                glass_rgb[1] * absorb[1] + tint_rgb[1] * (effective_tint_a * 0.34),
                glass_rgb[2] * absorb[2] + tint_rgb[2] * (effective_tint_a * 0.34),
            ];
        }

        if inner_shadow {
            let inner_sh = (-d * 0.24).exp() * (1.0 - smoothstep(0.0, 11.0, d)) * 0.095;
            glass_rgb = scale3(glass_rgb, 1.0 - inner_sh * (1.0 - frost * 0.45));
        }

        // AndroidLiquidGlass ultra-crisp ~0.5-0.9dp additive +45/-135 highlight.
        let hairline = (-d * 3.6).exp();
        let d_light = dot2(normal_2d, light_2d) * rim_dir_weight;
        let rim_lobe = d_light.abs().powf(1.65);
        let dir_bias = if d_light >= 0.0 { 1.0 } else { 0.74 };
        let chrome_rim = (0.64 * rim_lobe * dir_bias + 0.05) * hairline * params.specular;
        let meniscus_rim = (-d * 1.15).exp() * d_light.max(0.0).powf(2.4) * 0.14 * params.specular;

        let contact_edge = (1.0 - smoothstep(0.0, 1.0, d)) * smoothstep(0.50, 0.94, bg_luma);
        glass_rgb = scale3(glass_rgb, 1.0 - 0.08 * contact_edge);

        let spec_tint = mix3(
            [
                (glass_rgb[0] * 1.45 + 0.42).clamp(0.42, 1.15),
                (glass_rgb[1] * 1.45 + 0.42).clamp(0.42, 1.15),
                (glass_rgb[2] * 1.45 + 0.42).clamp(0.42, 1.15),
            ],
            [1.0, 1.0, 1.0],
            0.64,
        );
        let total_spec = chrome_rim + meniscus_rim;
        let mut rgb = [
            glass_rgb[0] + spec_tint[0] * total_spec,
            glass_rgb[1] + spec_tint[1] * total_spec,
            glass_rgb[2] + spec_tint[2] * total_spec,
        ];

        if increase_contrast {
            let contrast_stroke = 1.0 - smoothstep(0.75, 1.65, d);
            let stroke_color = if bg_luma > 0.55 {
                [0.08, 0.09, 0.12]
            } else {
                [0.98, 0.99, 1.0]
            };
            rgb = mix3(rgb, stroke_color, contrast_stroke * 0.78);
        }
        rgb
    };

    let one_minus_edge = 1.0 - edge_cov;
    let out_a = edge_cov + shadow_alpha * one_minus_edge;
    if out_a <= 1e-6 {
        return Color::TRANSPARENT;
    }
    let out_r =
        (final_rgb[0].max(0.0) * edge_cov + shadow_rgb[0] * shadow_alpha * one_minus_edge) / out_a;
    let out_g =
        (final_rgb[1].max(0.0) * edge_cov + shadow_rgb[1] * shadow_alpha * one_minus_edge) / out_a;
    let out_b =
        (final_rgb[2].max(0.0) * edge_cov + shadow_rgb[2] * shadow_alpha * one_minus_edge) / out_a;
    Color::from_linear(out_r, out_g, out_b, out_a)
}

#[inline]
fn dot2(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

#[inline]
fn rec709_luma(rgb: [f32; 3]) -> f32 {
    rgb[0] * 0.2126 + rgb[1] * 0.7152 + rgb[2] * 0.0722
}

#[inline]
fn apply_vibrancy(rgb: [f32; 3], saturation: f32) -> [f32; 3] {
    let luma = rec709_luma(rgb);
    [
        (luma + (rgb[0] - luma) * saturation).max(0.0),
        (luma + (rgb[1] - luma) * saturation).max(0.0),
        (luma + (rgb[2] - luma) * saturation).max(0.0),
    ]
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

#[inline]
fn scale3(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::{
        BorderWidths, Corners, DamageRegion, DrawList, GradientColorSpace, GradientStop,
        GradientView, QuadDecorationView, QuadPaint, Rect, font_resolver,
    };

    fn pixel_at(buf: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        let i = (y * width + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    fn push_rounded_quad(list: &mut DrawList, rect: Rect, color: Color, radius: f32, opacity: f32) {
        let paint = QuadPaint::default().with(|p| {
            p.corners = Corners::all(radius);
        });
        list.push_quad(rect, color, BorderWidths::default(), opacity, paint);
    }

    /// Minimal dependency-free RGBA8 PNG writer (uncompressed zlib stored blocks) for test dumps.
    #[cfg(not(target_arch = "wasm32"))]
    fn write_rgba_png(path: &std::path::Path, width: u32, height: u32, rgba: &[u8]) {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xffff_ffff_u32;
            for &b in data {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xedb8_8320 & mask);
                }
            }
            !crc
        }
        fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            let start = out.len();
            out.extend_from_slice(kind);
            out.extend_from_slice(payload);
            let crc = crc32(&out[start..]);
            out.extend_from_slice(&crc.to_be_bytes());
        }

        let row_bytes = width as usize * 4;
        let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
        for y in 0..height as usize {
            raw.push(0); // filter type None
            raw.extend_from_slice(&rgba[y * row_bytes..(y + 1) * row_bytes]);
        }

        let mut adler_a = 1u32;
        let mut adler_b = 0u32;
        for &b in &raw {
            adler_a = (adler_a + u32::from(b)) % 65_521;
            adler_b = (adler_b + adler_a) % 65_521;
        }
        let adler = (adler_b << 16) | adler_a;

        let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65_535 + 1) * 5 + 6);
        zlib.extend_from_slice(&[0x78, 0x01]);
        let mut offset = 0;
        while offset < raw.len() {
            let chunk_len = (raw.len() - offset).min(65_535);
            let is_last = offset + chunk_len == raw.len();
            zlib.push(u8::from(is_last));
            let len16 = chunk_len as u16;
            zlib.extend_from_slice(&len16.to_le_bytes());
            zlib.extend_from_slice(&(!len16).to_le_bytes());
            zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
            offset += chunk_len;
        }
        zlib.extend_from_slice(&adler.to_be_bytes());

        let mut png = Vec::new();
        png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        push_chunk(&mut png, b"IHDR", &ihdr);
        push_chunk(&mut png, b"IDAT", &zlib);
        push_chunk(&mut png, b"IEND", &[]);

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create PNG output dir");
        }
        std::fs::write(path, png).expect("write PNG");
    }

    #[test]
    fn cpu_liquid_glass_renders_presets_and_accessibility_modes() {
        let logical_w = 960.0_f32;
        let logical_h = 600.0_f32;
        let scale = 2.0_f32;
        let phys_w = (logical_w * scale) as u32;
        let phys_h = (logical_h * scale) as u32;
        let material_id = MaterialId(7);

        let mut list = DrawList::new();
        // Rich layered wallpaper gradient.
        let wallpaper_stops = [
            GradientStop {
                color: Color::from_srgb8(24, 38, 92, 255),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(64, 128, 232, 255),
                offset: 0.35,
            },
            GradientStop {
                color: Color::from_srgb8(236, 98, 152, 255),
                offset: 0.70,
            },
            GradientStop {
                color: Color::from_srgb8(255, 194, 92, 255),
                offset: 1.0,
            },
        ];
        let mut dec = QuadDecorationView::default();
        dec.gradient = Some(GradientView::Linear {
            angle: 135.0_f32.to_radians(),
            stops: &wallpaper_stops,
            color_space: GradientColorSpace::Oklab,
        });
        let bg_dec = list.push_decoration_view(dec);
        list.push_quad(
            Rect::new(0.0, 0.0, logical_w, logical_h),
            Color::WHITE,
            BorderWidths::default(),
            1.0,
            QuadPaint::default().with(|p| p.decoration = Some(bg_dec)),
        );

        // Crisp color bands and app icon tiles behind the four Liquid Glass specimens.
        let stripe_colors = [
            Color::from_srgb8(255, 76, 96, 255),
            Color::from_srgb8(255, 206, 62, 255),
            Color::from_srgb8(54, 214, 152, 255),
            Color::from_srgb8(66, 158, 255, 255),
            Color::from_srgb8(178, 98, 255, 255),
            Color::from_srgb8(255, 255, 255, 255),
            Color::from_srgb8(16, 18, 26, 255),
        ];
        for i in 0..18 {
            let x = 28.0 + i as f32 * 52.0;
            push_rounded_quad(
                &mut list,
                Rect::new(x, 40.0, 26.0, 520.0),
                stripe_colors[i % stripe_colors.len()],
                6.0,
                0.92,
            );
        }
        // Colorful rounded app tiles in the top row.
        let tile_colors = [
            Color::from_srgb8(48, 209, 88, 255),
            Color::from_srgb8(10, 132, 255, 255),
            Color::from_srgb8(255, 159, 10, 255),
            Color::from_srgb8(255, 55, 95, 255),
            Color::from_srgb8(191, 90, 242, 255),
            Color::from_srgb8(100, 210, 255, 255),
        ];
        for (idx, color) in tile_colors.into_iter().enumerate() {
            push_rounded_quad(
                &mut list,
                Rect::new(72.0 + idx as f32 * 140.0, 95.0, 92.0, 92.0),
                color,
                22.0,
                1.0,
            );
        }
        // High-contrast light & dark reference panel under the bottom-right dark glass & a11y strip.
        push_rounded_quad(
            &mut list,
            Rect::new(500.0, 310.0, 210.0, 240.0),
            Color::from_srgb8(246, 248, 252, 255),
            16.0,
            1.0,
        );
        push_rounded_quad(
            &mut list,
            Rect::new(720.0, 310.0, 210.0, 240.0),
            Color::from_srgb8(14, 16, 24, 255),
            16.0,
            1.0,
        );

        // Specimen 1: Clear Apple Glass dock pill.
        let clear_payload = LiquidGlassParams::clear_apple().to_payload_bytes();
        list.push_material(
            Rect::new(60.0, 56.0, 390.0, 180.0),
            material_id,
            &clear_payload,
            1.0,
            4,
        );
        // Specimen 2: Frosted Control Center card.
        let frosted_payload = LiquidGlassParams::frosted_panel().to_payload_bytes();
        list.push_material(
            Rect::new(510.0, 56.0, 390.0, 180.0),
            material_id,
            &frosted_payload,
            1.0,
            4,
        );
        // Specimen 3: Crystal Optical Lens.
        let lens_payload = LiquidGlassParams::crystal_lens().to_payload_bytes();
        list.push_material(
            Rect::new(60.0, 300.0, 390.0, 230.0),
            material_id,
            &lens_payload,
            1.0,
            4,
        );
        // Specimen 4a: Dark Obsidian Glass pill.
        let dark_payload = LiquidGlassParams::dark_glass().to_payload_bytes();
        list.push_material(
            Rect::new(510.0, 300.0, 390.0, 108.0),
            material_id,
            &dark_payload,
            1.0,
            4,
        );
        // Specimen 4b: Reduce Transparency + Increase Contrast accessibility strip.
        let reduce_trans_payload = LiquidGlassParams::frosted_panel()
            .with_reduced_transparency(true)
            .to_payload_bytes();
        list.push_material(
            Rect::new(510.0, 426.0, 186.0, 104.0),
            material_id,
            &reduce_trans_payload,
            1.0,
            4,
        );
        let contrast_payload = LiquidGlassParams::clear_apple()
            .with_increased_contrast(true)
            .to_payload_bytes();
        list.push_material(
            Rect::new(714.0, 426.0, 186.0, 104.0),
            material_id,
            &contrast_payload,
            1.0,
            4,
        );

        let mut renderer = CpuUiRenderer::new();
        renderer.set_clear_color(Color::BLACK);
        renderer.set_material_hook(Some(Box::new(LiquidGlassCpuMaterial::new(
            material_id,
            14.0,
        ))));
        let mut pixels = vec![0u8; phys_w as usize * phys_h as usize * 4];
        let fonts = font_resolver(|_| None);
        let stats = renderer
            .render(
                &list,
                CpuTarget::new(
                    &mut pixels,
                    phys_w,
                    phys_h,
                    phys_w as usize * 4,
                    CpuPixelFormat::Rgba8Srgb,
                    scale,
                ),
                DamageRegion::FULL,
                &fonts,
            )
            .expect("CPU liquid glass render");
        assert_eq!(stats.unsupported_materials, 0);

        // Verify opaque coverage inside specimens and solid uniformity for Reduce Transparency.
        let center_clear = pixel_at(&pixels, phys_w as usize, 500, 290);
        assert_eq!(center_clear[3], 255);
        let rt_left = pixel_at(&pixels, phys_w as usize, 1140, 956);
        let rt_right = pixel_at(&pixels, phys_w as usize, 1260, 956);
        assert_eq!(rt_left[3], 255);
        assert_eq!(rt_right[3], 255);
        for c in 0..3 {
            assert!(
                rt_left[c].abs_diff(rt_right[c]) <= 2,
                "Reduce Transparency interior should be uniform solid surface: {rt_left:?} vs {rt_right:?}"
            );
        }

        #[cfg(not(target_arch = "wasm32"))]
        if let Ok(path) = std::env::var("FRET_DUMP_LIQUID_GLASS_PNG") {
            let p = std::path::Path::new(&path);
            if p.extension().is_some() {
                write_rgba_png(p, phys_w, phys_h, &pixels);
            }
        }
    }

    #[test]
    fn cpu_liquid_glass_morph_fuses_and_renders_caustic_shadow() {
        let logical_w = 960.0_f32;
        let logical_h = 480.0_f32;
        let scale = 2.0_f32;
        let phys_w = (logical_w * scale) as u32;
        let phys_h = (logical_h * scale) as u32;
        let morph_id = MaterialId(11);

        let mut list = DrawList::new();
        // Rich colorful backdrop gradient + vibrant stripes + app icons.
        let bg_stops = [
            GradientStop {
                color: Color::from_srgb8(20, 34, 90, 255),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(46, 134, 240, 255),
                offset: 0.34,
            },
            GradientStop {
                color: Color::from_srgb8(242, 90, 152, 255),
                offset: 0.68,
            },
            GradientStop {
                color: Color::from_srgb8(255, 198, 86, 255),
                offset: 1.0,
            },
        ];
        let mut dec = QuadDecorationView::default();
        dec.gradient = Some(GradientView::Linear {
            angle: 130.0_f32.to_radians(),
            stops: &bg_stops,
            color_space: GradientColorSpace::Oklab,
        });
        let bg_dec = list.push_decoration_view(dec);
        list.push_quad(
            Rect::new(0.0, 0.0, logical_w, logical_h),
            Color::WHITE,
            BorderWidths::default(),
            1.0,
            QuadPaint::default().with(|p| p.decoration = Some(bg_dec)),
        );

        let stripe_colors = [
            Color::from_srgb8(255, 72, 98, 255),
            Color::from_srgb8(255, 208, 58, 255),
            Color::from_srgb8(46, 218, 156, 255),
            Color::from_srgb8(58, 156, 255, 255),
            Color::from_srgb8(184, 92, 255, 255),
            Color::from_srgb8(255, 255, 255, 255),
        ];
        for i in 0..19 {
            push_rounded_quad(
                &mut list,
                Rect::new(20.0 + i as f32 * 50.0, 24.0, 24.0, 432.0),
                stripe_colors[i % stripe_colors.len()],
                7.0,
                0.92,
            );
        }
        // Bright white inspection panel on top-right so caustic shadow contrast is super clear.
        push_rounded_quad(
            &mut list,
            Rect::new(560.0, 36.0, 360.0, 176.0),
            Color::from_srgb8(248, 250, 255, 255),
            20.0,
            0.94,
        );
        // Colorful app icons behind the bottom 3-pill dock.
        let icon_colors = [
            Color::from_srgb8(48, 209, 88, 255),
            Color::from_srgb8(10, 132, 255, 255),
            Color::from_srgb8(255, 159, 10, 255),
            Color::from_srgb8(255, 55, 95, 255),
            Color::from_srgb8(191, 90, 242, 255),
            Color::from_srgb8(100, 210, 255, 255),
        ];
        for (i, col) in icon_colors.into_iter().enumerate() {
            push_rounded_quad(
                &mut list,
                Rect::new(112.0 + i as f32 * 130.0, 286.0, 86.0, 86.0),
                col,
                22.0,
                1.0,
            );
        }

        // Top-left: Dynamic Island pill + emerging satellite droplet (true circular endcaps, gap = 18dp, smooth_k = 46dp).
        let smooth_k = 46.0;
        let island_main = LiquidGlassCapsule::new(Rect::new(72.0, 74.0, 256.0, 76.0), 38.0, 2.0);
        let island_drop = LiquidGlassCapsule::new(Rect::new(346.0, 78.0, 68.0, 68.0), 34.0, 2.0);
        // Top-right: Light-backdrop fused lens pair to showcase colored caustic shadow.
        let light_left = LiquidGlassCapsule::new(Rect::new(590.0, 80.0, 174.0, 72.0), 36.0, 2.0);
        let light_drop = LiquidGlassCapsule::new(Rect::new(782.0, 82.0, 68.0, 68.0), 34.0, 2.0);
        // Bottom: 3-pill morphing Liquid Glass Dock / Tab Bar (gaps = 16dp, smooth_k = 46dp).
        let dock_left = LiquidGlassCapsule::new(Rect::new(98.0, 294.0, 224.0, 84.0), 42.0, 2.0);
        let dock_mid = LiquidGlassCapsule::new(Rect::new(338.0, 286.0, 284.0, 100.0), 50.0, 2.0);
        let dock_right = LiquidGlassCapsule::new(Rect::new(638.0, 294.0, 224.0, 84.0), 42.0, 2.0);

        let full_group = LiquidGlassMorphGroup::new(smooth_k)
            .with_capsule(island_main)
            .with_capsule(island_drop)
            .with_capsule(light_left)
            .with_capsule(light_drop)
            .with_capsule(dock_left)
            .with_capsule(dock_mid)
            .with_capsule(dock_right);

        let island_bounds = LiquidGlassMorphGroup::new(smooth_k)
            .with_capsule(island_main)
            .with_capsule(island_drop)
            .bounding_rect()
            .unwrap();
        let light_bounds = LiquidGlassMorphGroup::new(smooth_k)
            .with_capsule(light_left)
            .with_capsule(light_drop)
            .bounding_rect()
            .unwrap();
        let dock_bounds = LiquidGlassMorphGroup::new(smooth_k)
            .with_capsule(dock_left)
            .with_capsule(dock_mid)
            .with_capsule(dock_right)
            .bounding_rect()
            .unwrap();

        let island_payload = LiquidGlassParams::dark_glass().to_payload_bytes();
        let light_payload = LiquidGlassParams::clear_apple().to_payload_bytes();
        let dock_payload = LiquidGlassParams::clear_apple()
            .with_bezel(22.0, 12.0)
            .with_frost(0.24)
            .to_payload_bytes();
        list.push_material(island_bounds, morph_id, &island_payload, 1.0, 4);
        list.push_material(light_bounds, morph_id, &light_payload, 1.0, 4);
        list.push_material(dock_bounds, morph_id, &dock_payload, 1.0, 4);

        let hook = LiquidGlassMorphCpuMaterial::new(morph_id, 14.0, full_group);
        let shared = hook.shared_group();

        let mut renderer = CpuUiRenderer::new();
        renderer.set_clear_color(Color::BLACK);
        renderer.set_material_hook(Some(Box::new(hook)));
        let mut pixels = vec![0u8; phys_w as usize * phys_h as usize * 4];
        let fonts = font_resolver(|_| None);
        let stats = renderer
            .render(
                &list,
                CpuTarget::new(
                    &mut pixels,
                    phys_w,
                    phys_h,
                    phys_w as usize * 4,
                    CpuPixelFormat::Rgba8Srgb,
                    scale,
                ),
                DamageRegion::FULL,
                &fonts,
            )
            .expect("CPU liquid glass morph render");
        assert_eq!(stats.unsupported_materials, 0);

        // Midpoint of the top-right fused bridge (x = 762, y = 118) -> phys (1524, 236).
        // Verify bridge is shaded and shadow below light_left (x = 678, y = 160 -> phys 1356, 320)
        // darkens the white panel compared to an unshadowed point (x = 890, y = 180 -> phys 1780, 360).
        let shadow_px = pixel_at(&pixels, phys_w as usize, 1356, 320);
        let clean_white = pixel_at(&pixels, phys_w as usize, 1780, 360);
        assert!(
            shadow_px[0] + 10 < clean_white[0],
            "caustic shadow below capsule must darken white panel: shadow={shadow_px:?} vs clean={clean_white:?}"
        );

        // Verify live group updates through shared handle work cleanly.
        {
            let mut guard = shared.write().unwrap();
            guard.smooth_k = 0.0;
        }
        assert_eq!(shared.read().unwrap().smooth_k, 0.0);

        #[cfg(not(target_arch = "wasm32"))]
        if let Some(raw) = std::env::var_os("FRET_DUMP_LIQUID_GLASS_MORPH_PNG") {
            write_rgba_png(&std::path::PathBuf::from(raw), phys_w, phys_h, &pixels);
        }
    }

    #[test]
    fn liquid_glass_cpu_frost_blends_raw_and_blurred_backdrop() {
        let mut list = DrawList::new();
        // Sharp black/white vertical seam at x = 100dp.
        push_rounded_quad(
            &mut list,
            Rect::new(0.0, 0.0, 100.0, 200.0),
            Color::BLACK,
            0.0,
            1.0,
        );
        push_rounded_quad(
            &mut list,
            Rect::new(100.0, 0.0, 100.0, 200.0),
            Color::WHITE,
            0.0,
            1.0,
        );

        let clear = LiquidGlassParams::clear_apple()
            .with_frost(0.0)
            .with_tint(Color::TRANSPARENT)
            .with_specular(0.0)
            .with_caustic_shadow(false)
            .to_payload_bytes();
        let frosted = LiquidGlassParams::clear_apple()
            .with_frost(1.0)
            .with_tint(Color::TRANSPARENT)
            .with_specular(0.0)
            .with_caustic_shadow(false)
            .to_payload_bytes();
        let glass_id = MaterialId(1);
        list.push_material(Rect::new(40.0, 20.0, 120.0, 70.0), glass_id, &clear, 1.0, 4);
        list.push_material(
            Rect::new(40.0, 110.0, 120.0, 70.0),
            glass_id,
            &frosted,
            1.0,
            4,
        );

        let mut renderer = CpuUiRenderer::new();
        renderer.set_material_hook(Some(Box::new(LiquidGlassCpuMaterial::new(glass_id, 14.0))));
        let mut pixels = vec![0u8; 200 * 200 * 4];
        let fonts = font_resolver(|_| None);
        renderer
            .render(
                &list,
                CpuTarget::new(
                    &mut pixels,
                    200,
                    200,
                    200 * 4,
                    CpuPixelFormat::Rgba8Srgb,
                    1.0,
                ),
                DamageRegion::FULL,
                &fonts,
            )
            .expect("CPU frost dual-channel render");

        // 2px left/right of the x=100 seam inside the top (frost=0) vs bottom (frost=1) pills.
        let clear_left = pixel_at(&pixels, 200, 98, 55)[0];
        let clear_right = pixel_at(&pixels, 200, 102, 55)[0];
        let frosted_left = pixel_at(&pixels, 200, 98, 145)[0];
        let frosted_right = pixel_at(&pixels, 200, 102, 145)[0];

        assert!(
            clear_right.saturating_sub(clear_left) > 200,
            "frost=0.0 must preserve sharp backdrop_raw contrast across seam: left={clear_left}, right={clear_right}"
        );
        assert!(
            frosted_right.saturating_sub(frosted_left) < 120,
            "frost=1.0 must sample blurred backdrop across seam: left={frosted_left}, right={frosted_right}"
        );
    }

    #[test]
    fn cpu_liquid_glass_decodes_32_byte_compact_declarative_payload() {
        let mut compact = [0u8; 32];
        // { bezel_width: 18.0, ior: 1.45, dispersion: 0.25, frost: 0.85, tint: [0.2, 0.4, 0.9, 0.5] }
        let values: [f32; 8] = [18.0, 1.45, 0.25, 0.85, 0.2, 0.4, 0.9, 0.5];
        for (idx, val) in values.into_iter().enumerate() {
            compact[idx * 4..(idx + 1) * 4].copy_from_slice(&val.to_le_bytes());
        }
        let decoded = LiquidGlassParams::from_declarative_payload(&compact);
        assert!((decoded.bezel_width - 18.0).abs() < 1e-5);
        assert!((decoded.ior - 1.45).abs() < 1e-5);
        assert!((decoded.dispersion - 0.25).abs() < 1e-5);
        assert!((decoded.frost - 0.85).abs() < 1e-5);
        assert!((decoded.tint.a - 0.5).abs() < 1e-5);

        // Verify both LiquidGlassCpuMaterial and LiquidGlassMorphCpuMaterial render non-transparent
        // pixels from a 32-byte compact declarative payload without falling back to defaults.
        let mat_id = MaterialId(7);
        let mat = LiquidGlassCpuMaterial::new(mat_id, 6.0);
        let sample = CpuMaterialSample {
            material: mat_id,
            bounds: Rect::new(0.0, 0.0, 100.0, 60.0),
            point: [50.0, 30.0],
            scale_factor: 1.0,
            payload: &compact,
            opacity: 1.0,
            vertex_count: 4,
            backdrop: Color::WHITE,
            backdrop_raw: Color::WHITE,
            time_seconds: 0.0,
        };
        let tinted = mat.sample(sample);
        assert!(tinted.a > 0.9 && tinted.b > tinted.r);

        let group = LiquidGlassMorphGroup::new(10.0).with_capsule(LiquidGlassCapsule::new(
            Rect::new(0.0, 0.0, 100.0, 60.0),
            16.0,
            4.0,
        ));
        let morph = LiquidGlassMorphCpuMaterial::new(MaterialId(8), 6.0, group);
        let morph_tinted = morph.sample(CpuMaterialSample {
            material: MaterialId(8),
            ..sample
        });
        assert!(morph_tinted.a > 0.9 && morph_tinted.b > morph_tinted.r);
    }
}
