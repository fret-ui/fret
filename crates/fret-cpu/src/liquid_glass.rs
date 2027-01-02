//! Software [`CpuMaterialHook`] implementation for Fret's Liquid Glass material.
//!
//! Matches the GPU superellipse geometry, convex bevel normal profile, accessibility flags,
//! linear Rec.709 vibrancy boost, adaptive tint, and directional Fresnel rim highlight over
//! `fret-cpu`'s pre-blurred linear backdrop.

use fret_render::{
    Color, MaterialId,
    liquid_glass::{
        LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD, LIQUID_GLASS_FLAG_INCREASE_CONTRAST,
        LIQUID_GLASS_FLAG_REDUCE_MOTION, LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY,
    },
};

pub use fret_render::liquid_glass::{LIQUID_GLASS_MATERIAL, LiquidGlassParams};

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

    fn sample(&self, sample: CpuMaterialSample<'_>) -> Color {
        let params = LiquidGlassParams::from_payload_bytes(sample.payload)
            .unwrap_or_else(LiquidGlassParams::clear_apple);
        let half_w = (sample.bounds.width * 0.5).max(1e-4);
        let half_h = (sample.bounds.height * 0.5).max(1e-4);
        let min_half = half_w.min(half_h);
        let p = [
            sample.point[0] - (sample.bounds.x + half_w),
            sample.point[1] - (sample.bounds.y + half_h),
        ];

        let radius = params.corner_radius.clamp(0.0, min_half);
        let exponent = params.corner_exponent.clamp(2.0, 6.0);
        let (signed_dist, normal_2d) = superellipse_box_sdf(p, [half_w, half_h], radius, exponent);

        let aa_width = (1.0 / sample.scale_factor.max(1e-4)).max(1e-5);
        let edge_cov = (0.5 - signed_dist / aa_width).clamp(0.0, 1.0);
        if edge_cov <= 0.0 {
            return Color::TRANSPARENT;
        }

        let d = (-signed_dist).max(0.0);
        let reduce_transparency = (params.flags & LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY) != 0;
        let increase_contrast = (params.flags & LIQUID_GLASS_FLAG_INCREASE_CONTRAST) != 0;
        let reduce_motion = (params.flags & LIQUID_GLASS_FLAG_REDUCE_MOTION) != 0;
        let light_angle = if reduce_motion {
            LIQUID_GLASS_DEFAULT_LIGHT_ANGLE_RAD
        } else {
            params.light_angle_rad
        };
        let light_2d = [light_angle.cos(), light_angle.sin()];
        let tint = params.tint.to_array();
        let tint_rgb = [tint[0], tint[1], tint[2]];
        let tint_alpha = tint[3].clamp(0.0, 1.0);

        if reduce_transparency {
            let tint_luma = rec709_luma(tint_rgb);
            let is_dark = tint_luma < 0.35;
            let base_surface = if is_dark {
                mix3([0.045, 0.048, 0.060], tint_rgb, 0.65)
            } else {
                mix3([0.76, 0.78, 0.82], tint_rgb, 0.45)
            };
            let vertical_grad = (1.0 - (p[1] / half_h.max(1.0)) * 0.06).clamp(0.94, 1.06);
            let border_band = 1.0 - smoothstep(0.65, 1.85, d);
            let light_align = dot2(normal_2d, light_2d);
            let border_color = match (is_dark, light_align > 0.0) {
                (false, true) => [0.98, 0.99, 1.0],
                (false, false) => [0.50, 0.52, 0.58],
                (true, true) => [0.42, 0.46, 0.54],
                (true, false) => [0.16, 0.17, 0.21],
            };
            let border_strength = if increase_contrast { 0.92 } else { 0.55 };
            let shaded = scale3(base_surface, vertical_grad);
            let solid = mix3(shaded, border_color, border_band * border_strength);
            return Color::from_linear(solid[0], solid[1], solid[2], edge_cov);
        }

        // Convex squircle dome bevel height profile matching the GPU shader.
        let bw = params.bezel_width.min(min_half).max(1.0);
        let t = (d / bw).clamp(0.0, 1.0);
        let one_minus_t = 1.0 - t;
        let one_minus_t2 = one_minus_t * one_minus_t;
        let one_minus_t4 = one_minus_t2 * one_minus_t2;
        let u = (1.0 - one_minus_t4).max(1e-4);
        let dz_dd = if t < 1.0 && params.bezel_height > 0.0 {
            ((params.bezel_height / bw) * (one_minus_t2 * one_minus_t) * u.powf(-0.75)).min(5.0)
        } else {
            0.0
        };
        let normal_3d = normalize3([normal_2d[0] * dz_dd, normal_2d[1] * dz_dd, 1.0]);

        // Pre-blurred backdrop from fret-cpu + Rec.709 vibrancy + adaptive tint.
        let bg = [sample.backdrop.r, sample.backdrop.g, sample.backdrop.b];
        let mut glass_rgb = apply_vibrancy(bg, params.vibrancy);
        let bg_luma = rec709_luma(glass_rgb);
        let effective_tint_a = if increase_contrast {
            (tint_alpha * 1.65 + 0.16).min(0.86)
        } else {
            tint_alpha
        };
        glass_rgb = mix3(glass_rgb, tint_rgb, effective_tint_a);

        // Crisp directional Fresnel specular, opposing caustic bounce, and jewel hairline rim.
        let outer_lip = 1.0 - smoothstep(0.0, 0.52, t);
        let hairline = (-d * 1.15).exp();
        let inner_glow = (-d * 0.42).exp();
        let light_dir = normalize3([light_2d[0] * 0.65, light_2d[1] * 0.65, 0.76]);
        let half_vec = normalize3([light_dir[0], light_dir[1], light_dir[2] + 1.0]);
        let ndh = dot3(normal_3d, half_vec).max(0.0);
        let spec_primary = ndh.powf(44.0) * outer_lip * params.specular;
        let grazing = (1.0 - normal_3d[2].clamp(0.0, 1.0)).powf(3.4);
        let dir_top_left = dot2(normal_2d, light_2d).max(0.0);
        let dir_bot_right = dot2(normal_2d, [-light_2d[0], -light_2d[1]]).max(0.0);
        let fresnel = grazing * (0.08 + 0.92 * dir_top_left) * params.specular;
        let top_crescent = (0.58 * dir_top_left.powf(1.5) * hairline
            + 0.14 * dir_top_left * inner_glow
            + 0.08 * hairline)
            * params.specular;
        let caustic_bounce = 0.34
            * dir_bot_right.powf(2.2)
            * (0.65 * hairline + 0.35 * inner_glow)
            * params.specular;

        let contact_edge = (1.0 - smoothstep(0.0, 1.25, d)) * smoothstep(0.28, 0.85, bg_luma);
        glass_rgb = scale3(glass_rgb, 1.0 - 0.16 * contact_edge);

        let spec_tint = mix3([1.0, 1.0, 1.0], [0.93, 0.97, 1.0], 0.22);
        let total_spec = spec_primary * 0.46 + fresnel * 0.28 + top_crescent + caustic_bounce;
        let mut final_rgb = [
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
            final_rgb = mix3(final_rgb, stroke_color, contrast_stroke * 0.78);
        }

        Color::from_linear(
            final_rgb[0].max(0.0),
            final_rgb[1].max(0.0),
            final_rgb[2].max(0.0),
            edge_cov,
        )
    }
}

/// Evaluates the exact continuous superellipse SDF and outward unit normal matching `fret_superellipse_edge`.
fn superellipse_box_sdf(
    p: [f32; 2],
    half_size: [f32; 2],
    radius: f32,
    exponent: f32,
) -> (f32, [f32; 2]) {
    let q = [
        p[0].abs() - half_size[0] + radius,
        p[1].abs() - half_size[1] + radius,
    ];
    let signs = [
        if p[0] >= 0.0 { 1.0 } else { -1.0 },
        if p[1] >= 0.0 { 1.0 } else { -1.0 },
    ];
    if exponent > 2.0 && radius > 0.0 && q[0] > 0.0 && q[1] > 0.0 {
        let span = q[0].max(q[1]);
        let unit = [q[0] / span, q[1] / span];
        let norm = (unit[0].powf(exponent) + unit[1].powf(exponent)).powf(1.0 / exponent);
        let grad = [
            (unit[0] / norm).powf(exponent - 1.0),
            (unit[1] / norm).powf(exponent - 1.0),
        ];
        let mag = (grad[0] * grad[0] + grad[1] * grad[1]).sqrt().max(1e-20);
        let dist = (span * norm - radius) / mag;
        let normal = [(grad[0] / mag) * signs[0], (grad[1] / mag) * signs[1]];
        (dist, normal)
    } else {
        let outside = [q[0].max(0.0), q[1].max(0.0)];
        let outer_dist = (outside[0] * outside[0] + outside[1] * outside[1]).sqrt();
        let dist = outer_dist + q[0].max(q[1]).min(0.0) - radius;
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

#[inline]
fn dot2(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-20);
    [v[0] / len, v[1] / len, v[2] / len]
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
            write_rgba_png(std::path::Path::new(&path), phys_w, phys_h, &pixels);
        }
    }
}
