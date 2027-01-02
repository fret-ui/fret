//! Software [`CpuMaterialHook`] fallback for Fret Studio's color-picker material.
//!
//! Mirrors `fret-wgpu`'s `studio_materials` shader (`color_picker.wgsl`) for
//! [`SV_MATERIAL`] (`@fret_ui/studio/color-picker-sv`) across all five payload modes:
//!
//! - `0.0` (and default): HSV saturation/value plane (`params.y` = hue degrees)
//! - `1.0`: OKHSL saturation/lightness plane (`params.y` = hue degrees)
//! - `2.0`: Horizontal hue bar (`params.y == 1.0` for OKHSL, otherwise HSV)
//! - `3.0`: Horizontal alpha ramp over a `24 x 2` linear checkerboard (`payload[1].rgb` = linear base color)
//! - `4.0`: Linear transparency checkerboard (`params.yz` = `(columns, rows)`)
//!
//! Clip coverage (including rounded-corner SDF clip scopes) and subtree opacity are
//! applied by [`CpuUiRenderer`] identically to `fret_clip_coverage * fret_material_opacity`
//! in `fret-wgpu`.

use fret_render::{Color, MaterialId};

use crate::{CpuMaterialHook, CpuMaterialSample, CpuUiRenderer, pixel};

/// Stable registry name for all Studio color-picker shader modes.
pub const SV_MATERIAL: &str = "@fret_ui/studio/color-picker-sv";

const DEFAULT_MATERIAL_ID: MaterialId = MaterialId(1);

const LMS_TO_RGB: [[f32; 3]; 3] = [
    [4.076_741_6, -3.307_711_6, 0.230_969_93],
    [-1.268_438, 2.609_757_4, -0.341_319_4],
    [-0.004_196_086_3, -0.703_418_6, 1.707_614_7],
];

/// Software [`CpuMaterialHook`] shading [`SV_MATERIAL`] draws on [`CpuUiRenderer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudioColorPickerCpuMaterial {
    material_id: MaterialId,
}

impl StudioColorPickerCpuMaterial {
    /// Creates a software Studio color-picker material hook bound to `material_id`.
    #[must_use]
    pub const fn new(material_id: MaterialId) -> Self {
        Self { material_id }
    }

    /// Returns the bound material identifier.
    #[must_use]
    pub const fn material_id(&self) -> MaterialId {
        self.material_id
    }
}

impl Default for StudioColorPickerCpuMaterial {
    fn default() -> Self {
        Self::new(DEFAULT_MATERIAL_ID)
    }
}

impl CpuMaterialHook for StudioColorPickerCpuMaterial {
    fn supports(&self, material: MaterialId) -> bool {
        material == self.material_id
    }

    fn sample(&self, sample: CpuMaterialSample<'_>) -> Color {
        let w = sample.bounds.width;
        let h = sample.bounds.height;
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return Color::TRANSPARENT;
        }
        let uv_x = ((sample.point[0] - sample.bounds.x) / w).clamp(0.0, 1.0);
        let uv_y = ((sample.point[1] - sample.bounds.y) / h).clamp(0.0, 1.0);
        let params = read_payload_vec4(sample.payload, 0);
        let color = read_payload_vec4(sample.payload, 1);
        let linear = workbench_color(params, color, [uv_x, uv_y]);
        Color::from_linear(
            finite_or_zero(linear[0]),
            finite_or_zero(linear[1]),
            finite_or_zero(linear[2]),
            1.0,
        )
    }
}

/// Registers [`StudioColorPickerCpuMaterial`] on `renderer` and returns its [`MaterialId`].
///
/// Calling this function multiple times on the same renderer returns the same [`MaterialId`]
/// until the renderer's material hook is replaced or cleared with
/// [`CpuUiRenderer::set_material_hook`]. If another [`CpuMaterialHook`] is already installed,
/// both hooks are chained so previously registered materials continue to render.
pub fn register_studio_materials(renderer: &mut CpuUiRenderer) -> MaterialId {
    renderer.install_studio_materials()
}

/// Internal multiplexer preserving an existing [`CpuMaterialHook`] when
/// [`register_studio_materials`] is called on a renderer that already has one.
pub(crate) struct ChainedMaterialHook {
    pub(crate) primary: StudioColorPickerCpuMaterial,
    pub(crate) fallback: Box<dyn CpuMaterialHook>,
}

impl CpuMaterialHook for ChainedMaterialHook {
    fn supports(&self, material: MaterialId) -> bool {
        self.primary.supports(material) || self.fallback.supports(material)
    }

    fn sample(&self, sample: CpuMaterialSample<'_>) -> Color {
        if self.primary.supports(sample.material) {
            self.primary.sample(sample)
        } else {
            self.fallback.sample(sample)
        }
    }

    fn backdrop_blur_radius(&self, material: MaterialId) -> f32 {
        if self.primary.supports(material) {
            self.primary.backdrop_blur_radius(material)
        } else {
            self.fallback.backdrop_blur_radius(material)
        }
    }

    fn padding(&self, material: MaterialId) -> f32 {
        if self.primary.supports(material) {
            self.primary.padding(material)
        } else {
            self.fallback.padding(material)
        }
    }
}

#[inline]
fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

fn read_payload_f32(payload: &[u8], byte_offset: usize) -> f32 {
    let mut bytes = [0u8; 4];
    if byte_offset < payload.len() {
        let len = (payload.len() - byte_offset).min(4);
        bytes[..len].copy_from_slice(&payload[byte_offset..byte_offset + len]);
    }
    finite_or_zero(f32::from_le_bytes(bytes))
}

fn read_payload_vec4(payload: &[u8], vec_index: usize) -> [f32; 4] {
    let base = vec_index * 16;
    [
        read_payload_f32(payload, base),
        read_payload_f32(payload, base + 4),
        read_payload_f32(payload, base + 8),
        read_payload_f32(payload, base + 12),
    ]
}

#[inline]
fn wgsl_fract(x: f32) -> f32 {
    x - x.floor()
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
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
fn srgb3_to_linear(rgb: [f32; 3]) -> [f32; 3] {
    [
        pixel::srgb_to_linear(rgb[0].max(0.0)),
        pixel::srgb_to_linear(rgb[1].max(0.0)),
        pixel::srgb_to_linear(rgb[2].max(0.0)),
    ]
}

fn hue_srgb(hue: f32) -> [f32; 3] {
    let hue = finite_or_zero(hue);
    let offsets = [0.0_f32, 2.0 / 3.0, 1.0 / 3.0];
    offsets.map(|offset| {
        let sector = wgsl_fract(hue + offset) * 6.0;
        ((sector - 3.0).abs() - 1.0).clamp(0.0, 1.0)
    })
}

fn linear_rgb(lightness: f32, chroma: f32, direction: [f32; 3]) -> [f32; 3] {
    let lms = [
        lightness + chroma * direction[0],
        lightness + chroma * direction[1],
        lightness + chroma * direction[2],
    ];
    let cube = [
        lms[0] * lms[0] * lms[0],
        lms[1] * lms[1] * lms[1],
        lms[2] * lms[2] * lms[2],
    ];
    [
        dot3(LMS_TO_RGB[0], cube),
        dot3(LMS_TO_RGB[1], cube),
        dot3(LMS_TO_RGB[2], cube),
    ]
}

fn gamut_step(
    lightness: f32,
    chroma: f32,
    direction: [f32; 3],
    weights: [f32; 3],
    boundary: f32,
) -> [f32; 2] {
    let lms = [
        lightness + chroma * direction[0],
        lightness + chroma * direction[1],
        lightness + chroma * direction[2],
    ];
    let squared = [lms[0] * lms[0], lms[1] * lms[1], lms[2] * lms[2]];
    let value = dot3(
        weights,
        [
            squared[0] * lms[0],
            squared[1] * lms[1],
            squared[2] * lms[2],
        ],
    ) - boundary;
    let slope = dot3(
        weights,
        [
            3.0 * direction[0] * squared[0],
            3.0 * direction[1] * squared[1],
            3.0 * direction[2] * squared[2],
        ],
    );
    let curvature = dot3(
        weights,
        [
            6.0 * direction[0] * direction[0] * lms[0],
            6.0 * direction[1] * direction[1] * lms[1],
            6.0 * direction[2] * direction[2] * lms[2],
        ],
    );
    let denom = slope * slope - 0.5 * value * curvature;
    if !denom.is_finite() || denom == 0.0 {
        return [0.0, 0.0];
    }
    let factor = slope / denom;
    [-value * factor, factor]
}

fn soft_min(a: f32, b: f32, power: f32) -> f32 {
    let low = a.min(b);
    let high = a.max(b);
    if high <= 0.0 || !high.is_finite() || !low.is_finite() {
        return 0.0;
    }
    low / (1.0 + (low / high).powf(power)).powf(1.0 / power)
}

// Ottosson's OKHSL mapping, using the same chroma fits and toe as color_picker.wgsl
// and fret-inspector.
fn okhsl_rgb(hue: f32, saturation: f32, tone: f32) -> [f32; 3] {
    let tone = finite_or_zero(tone);
    if tone <= 0.0 {
        return [0.0; 3];
    }
    if tone >= 1.0 {
        return [1.0; 3];
    }
    let lightness = (tone * (tone + 0.206)) / ((1.206 / 1.03) * (tone + 0.03));
    let saturation = finite_or_zero(saturation).clamp(0.0, 1.0);
    if saturation <= 0.0 {
        let gray = lightness * lightness * lightness;
        return [gray; 3];
    }
    let angle = finite_or_zero(hue) * std::f32::consts::TAU;
    let (b, a) = angle.sin_cos();
    let direction = [
        0.396_337_78 * a + 0.215_803_76 * b,
        -0.105_561_35 * a - 0.063_854_17 * b,
        -0.089_484_18 * a - 1.291_485_5 * b,
    ];
    let (channel, mut cusp_s) = if -1.881_703_3 * a - 0.809_364_9 * b > 1.0 {
        (
            0usize,
            1.190_862_8 + a * (1.765_767_3 + 0.755_152 * a + 0.567_712_4 * b) + 0.596_626_4 * b,
        )
    } else if 1.814_441 * a - 1.194_452_8 * b > 1.0 {
        (
            1usize,
            0.739_565_13
                + a * (-0.459_544_03 + 0.125_410_7 * a + 0.145_032_05 * b)
                + 0.082_854_27 * b,
        )
    } else {
        (
            2usize,
            1.357_336_5 + a * (-0.009_157_99 - 0.505_596_04 * a + 0.006_921_67 * b)
                - 1.151_302_1 * b,
        )
    };
    for _ in 0..3 {
        cusp_s += gamut_step(1.0, cusp_s, direction, LMS_TO_RGB[channel], 0.0)[0];
    }
    let cusp = linear_rgb(1.0, cusp_s, direction);
    let max_cusp = cusp[0].max(cusp[1]).max(cusp[2]).max(1e-20);
    let cusp_l = (1.0 / max_cusp).powf(1.0 / 3.0);
    let triangle =
        (lightness * cusp_s).min((1.0 - lightness) * cusp_l * cusp_s / (1.0 - cusp_l).max(1e-20));
    let mut limit = triangle;
    if lightness > cusp_l {
        for _ in 0..3 {
            let mut correction = 1e10_f32;
            for weights in LMS_TO_RGB {
                let step = gamut_step(lightness, limit, direction, weights, 1.0);
                if step[1] > 0.0 {
                    correction = correction.min(step[0]);
                }
            }
            if correction < 1e10 {
                limit += correction;
            }
        }
    }
    let mid_s = 0.115_169_93
        + 1.0
            / (7.447_789_7
                + 4.159_012_3 * b
                + a * (-2.195_573_6
                    + 1.751_984 * b
                    + a * (-2.137_049_4 - 10.023_01 * b
                        + a * (-4.248_945_7 + 5.387_708 * b + 4.698_91 * a))));
    let mid_t = 0.112_396_42
        + 1.0
            / (1.613_203_2 - 0.681_243_8 * b
                + a * (0.403_706_13
                    + 0.901_481_2 * b
                    + a * (-0.270_879_42
                        + 0.612_239_9 * b
                        + a * (0.002_992_15 - 0.453_995_67 * b - 0.146_618_72 * a))));
    let soft = soft_min(lightness * 0.4, (1.0 - lightness) * 0.8, 2.0);
    let mid = if triangle > 0.0 {
        0.9 * (limit / triangle) * soft_min(lightness * mid_s, (1.0 - lightness) * mid_t, 4.0)
    } else {
        0.0
    };
    let chroma = if saturation >= 0.8 {
        let t = (saturation - 0.8) / 0.2;
        if soft > 0.0 && limit > mid {
            let k = 0.3125 * mid * mid / soft;
            let denom = 1.0 - (1.0 - k / (limit - mid)) * t;
            if denom.is_finite() && denom.abs() > 0.0 {
                mid + t * k / denom
            } else {
                limit
            }
        } else {
            mid
        }
    } else {
        let t = saturation / 0.8;
        if mid > 0.0 && soft > 0.0 {
            let k = 0.8 * soft;
            let denom = 1.0 - (1.0 - k / mid) * t;
            if denom.is_finite() && denom.abs() > 0.0 {
                t * k / denom
            } else {
                mid
            }
        } else {
            0.0
        }
    };
    let rgb = linear_rgb(lightness, chroma, direction);
    [
        finite_or_zero(rgb[0]).clamp(0.0, 1.0),
        finite_or_zero(rgb[1]).clamp(0.0, 1.0),
        finite_or_zero(rgb[2]).clamp(0.0, 1.0),
    ]
}

fn checkerboard(uv: [f32; 2], cells: [f32; 2]) -> [f32; 3] {
    let cell_index = |coord: f32, count: f32| -> u32 {
        let count = if count.is_finite() {
            count.max(1.0)
        } else {
            1.0
        };
        let max_cell = (count - 1.0).max(0.0);
        (coord * count).floor().clamp(0.0, max_cell) as u32
    };
    let cx = cell_index(uv[0], cells[0]);
    let cy = cell_index(uv[1], cells[1]);
    let shade = if cx.wrapping_add(cy).is_multiple_of(2) {
        0.60
    } else {
        0.32
    };
    [shade; 3]
}

fn workbench_color(params: [f32; 4], color: [f32; 4], uv: [f32; 2]) -> [f32; 3] {
    if params[0] == 1.0 {
        return okhsl_rgb(params[1] / 360.0, uv[0], 1.0 - uv[1]);
    }
    if params[0] == 2.0 {
        if params[1] == 1.0 {
            return okhsl_rgb(uv[0], 0.95, 0.66);
        }
        return srgb3_to_linear(hue_srgb(uv[0]));
    }
    if params[0] == 4.0 {
        return checkerboard(uv, [params[1], params[2]]);
    }
    if params[0] == 3.0 {
        let base = [color[0], color[1], color[2]];
        return mix3(checkerboard(uv, [24.0, 2.0]), base, uv[0]);
    }
    let hue = hue_srgb(params[1] / 360.0);
    let value = 1.0 - uv[1];
    let mixed = mix3([1.0, 1.0, 1.0], hue, uv[0]);
    srgb3_to_linear([mixed[0] * value, mixed[1] * value, mixed[2] * value])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CpuPixelFormat, CpuTarget, CpuUiRenderer, LiquidGlassCpuMaterial};
    use fret_render::{ClipShape, Corners, DamageRegion, DrawCmd, DrawList, Rect, font_resolver};

    fn payload_bytes(params: [f32; 4], color: [f32; 4]) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, v) in params.into_iter().chain(color).enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&v.to_le_bytes());
        }
        out
    }

    fn make_sample<'a>(
        material: MaterialId,
        bounds: Rect,
        point: [f32; 2],
        payload: &'a [u8],
    ) -> CpuMaterialSample<'a> {
        CpuMaterialSample {
            material,
            bounds,
            point,
            payload,
            vertex_count: 4,
            backdrop: Color::TRANSPARENT,
            backdrop_raw: Color::TRANSPARENT,
            time_seconds: 0.0,
            scale_factor: 1.0,
            opacity: 1.0,
        }
    }

    fn pixel_at(buf: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        let i = (y * width + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    fn approx_eq_rgb(actual: Color, expected: [f32; 3], eps: f32) {
        assert_eq!(actual.a, 1.0);
        for (c, (a, e)) in [actual.r, actual.g, actual.b]
            .into_iter()
            .zip(expected)
            .enumerate()
        {
            assert!(
                (a - e).abs() <= eps,
                "channel {c} mismatch: actual={actual:?}, expected={expected:?} (eps={eps})"
            );
        }
    }

    // Independent double-precision linear RGB -> OKLab forward transform for OKHSL verification.
    fn linear_rgb_to_oklab(rgb: [f32; 3]) -> [f64; 3] {
        let [r, g, b] = rgb.map(f64::from);
        let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
        let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
        let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
        [
            0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s,
            1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s,
            0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s,
        ]
    }

    #[test]
    fn mode_0_hsv_sv_plane_corners_center_and_negative_hue() {
        let hook = StudioColorPickerCpuMaterial::default();
        let bounds = Rect::new(10.0, 20.0, 100.0, 100.0);

        // Hue 0 deg (red)
        let red_payload = payload_bytes([0.0, 0.0, 0.0, 0.0], [0.0; 4]);
        approx_eq_rgb(
            hook.sample(make_sample(
                hook.material_id(),
                bounds,
                [10.0, 20.0],
                &red_payload,
            )),
            [1.0, 1.0, 1.0],
            1e-5,
        );
        approx_eq_rgb(
            hook.sample(make_sample(
                hook.material_id(),
                bounds,
                [110.0, 20.0],
                &red_payload,
            )),
            [1.0, 0.0, 0.0],
            1e-5,
        );
        approx_eq_rgb(
            hook.sample(make_sample(
                hook.material_id(),
                bounds,
                [60.0, 120.0],
                &red_payload,
            )),
            [0.0, 0.0, 0.0],
            1e-5,
        );
        // Center: uv=(0.5, 0.5) => sRGB (0.5, 0.25, 0.25) converted to linear.
        approx_eq_rgb(
            hook.sample(make_sample(
                hook.material_id(),
                bounds,
                [60.0, 70.0],
                &red_payload,
            )),
            [
                pixel::srgb_to_linear(0.5),
                pixel::srgb_to_linear(0.25),
                pixel::srgb_to_linear(0.25),
            ],
            1e-5,
        );

        // Hue 120 deg (green) & negative hue -60 deg (300 deg magenta; tests WGSL fract parity).
        let green_payload = payload_bytes([0.0, 120.0, 0.0, 0.0], [0.0; 4]);
        approx_eq_rgb(
            hook.sample(make_sample(
                hook.material_id(),
                bounds,
                [110.0, 20.0],
                &green_payload,
            )),
            [0.0, 1.0, 0.0],
            1e-5,
        );
        let magenta_payload = payload_bytes([0.0, -60.0, 0.0, 0.0], [0.0; 4]);
        approx_eq_rgb(
            hook.sample(make_sample(
                hook.material_id(),
                bounds,
                [110.0, 20.0],
                &magenta_payload,
            )),
            [1.0, 0.0, 1.0],
            1e-5,
        );
    }

    #[test]
    fn mode_1_okhsl_plane_matches_reference_lightness_hue_and_boundaries() {
        let hook = StudioColorPickerCpuMaterial::default();
        let bounds = Rect::new(0.0, 0.0, 100.0, 100.0);

        // Boundaries: tone=1 (top) -> white, tone=0 (bottom) -> black, sat=0 (left) -> neutral gray.
        let p = payload_bytes([1.0, 210.0, 0.0, 0.0], [0.0; 4]);
        approx_eq_rgb(
            hook.sample(make_sample(hook.material_id(), bounds, [50.0, 0.0], &p)),
            [1.0, 1.0, 1.0],
            1e-5,
        );
        approx_eq_rgb(
            hook.sample(make_sample(hook.material_id(), bounds, [50.0, 100.0], &p)),
            [0.0, 0.0, 0.0],
            1e-5,
        );
        let mid_gray = hook.sample(make_sample(hook.material_id(), bounds, [0.0, 50.0], &p));
        let expected_l = (0.5_f32 * (0.5 + 0.206)) / ((1.206 / 1.03) * (0.5 + 0.03));
        approx_eq_rgb(mid_gray, [expected_l.powi(3); 3], 1e-5);

        // Sweep hues across all 3 gamut cusp branches, both sat < 0.8 and sat >= 0.8, and both
        // dark (lightness <= cusp_l) and light (lightness > cusp_l) tones.
        let cases = [
            (29.2_f32, 0.5_f32, 0.55_f32),
            (29.2, 0.92, 0.65),
            (142.5, 0.65, 0.72),
            (142.5, 0.95, 0.85),
            (264.0, 0.70, 0.45),
            (264.0, 0.90, 0.82),
            (330.0, 1.0, 0.50),
        ];
        for (hue_deg, sat, tone) in cases {
            let payload = payload_bytes([1.0, hue_deg, 0.0, 0.0], [0.0; 4]);
            let sample = make_sample(
                hook.material_id(),
                bounds,
                [sat * 100.0, (1.0 - tone) * 100.0],
                &payload,
            );
            let out = hook.sample(sample);
            assert!(
                out.r.is_finite() && out.g.is_finite() && out.b.is_finite(),
                "non-finite OKHSL output for ({hue_deg}, {sat}, {tone}): {out:?}"
            );
            assert!(
                (0.0..=1.0).contains(&out.r)
                    && (0.0..=1.0).contains(&out.g)
                    && (0.0..=1.0).contains(&out.b),
                "out-of-gamut OKHSL output: {out:?}"
            );
            let [l, a, b] = linear_rgb_to_oklab([out.r, out.g, out.b]);
            let expected_l = f64::from((tone * (tone + 0.206)) / ((1.206 / 1.03) * (tone + 0.03)));
            assert!(
                (l - expected_l).abs() < 2e-3,
                "OKLab L mismatch for ({hue_deg}, {sat}, {tone}): got {l}, expected {expected_l}"
            );
            let actual_hue = b.atan2(a).rem_euclid(std::f64::consts::TAU).to_degrees();
            let mut diff = (actual_hue - f64::from(hue_deg)).abs();
            if diff > 180.0 {
                diff = 360.0 - diff;
            }
            assert!(
                diff < 0.5,
                "OKLab hue mismatch for ({hue_deg}, {sat}, {tone}): got {actual_hue} deg"
            );
            // At sat == 1.0, at least one linear RGB channel should touch the sRGB gamut boundary.
            if sat >= 0.999 {
                let min_c = out.r.min(out.g).min(out.b);
                let max_c = out.r.max(out.g).max(out.b);
                assert!(
                    min_c < 1e-3 || max_c > 1.0 - 1e-3,
                    "sat=1.0 should lie on sRGB gamut boundary: {out:?}"
                );
            }
        }
    }

    #[test]
    fn mode_2_hue_bar_supports_hsv_and_okhsl() {
        let hook = StudioColorPickerCpuMaterial::default();
        let bounds = Rect::new(0.0, 0.0, 360.0, 16.0);

        let hsv_payload = payload_bytes([2.0, 0.0, 0.0, 0.0], [0.0; 4]);
        let expected_primaries = [
            (0.0, [1.0, 0.0, 0.0]),
            (60.0, [1.0, 1.0, 0.0]),
            (120.0, [0.0, 1.0, 0.0]),
            (180.0, [0.0, 1.0, 1.0]),
            (240.0, [0.0, 0.0, 1.0]),
            (300.0, [1.0, 0.0, 1.0]),
        ];
        for (x, rgb) in expected_primaries {
            let color = hook.sample(make_sample(
                hook.material_id(),
                bounds,
                [x, 8.0],
                &hsv_payload,
            ));
            approx_eq_rgb(color, rgb, 1e-5);
        }

        let okhsl_payload = payload_bytes([2.0, 1.0, 0.0, 0.0], [0.0; 4]);
        let ok_sample = hook.sample(make_sample(
            hook.material_id(),
            bounds,
            [120.0, 8.0],
            &okhsl_payload,
        ));
        approx_eq_rgb(ok_sample, okhsl_rgb(120.0 / 360.0, 0.95, 0.66), 1e-6);
        // OKHSL hue bar has uniform perceptual lightness rather than HSV's pure-green luminance.
        let [ok_l, _, _] = linear_rgb_to_oklab([ok_sample.r, ok_sample.g, ok_sample.b]);
        let expected_l = f64::from((0.66_f32 * (0.66 + 0.206)) / ((1.206 / 1.03) * (0.66 + 0.03)));
        assert!((ok_l - expected_l).abs() < 2e-3);
    }

    #[test]
    fn mode_3_alpha_bar_composites_linear_color_over_checkerboard() {
        let hook = StudioColorPickerCpuMaterial::default();
        let bounds = Rect::new(0.0, 0.0, 240.0, 20.0);
        let base = [0.8_f32, 0.2, 0.1, 1.0];
        let payload = payload_bytes([3.0, 0.0, 0.0, 0.0], base);

        // Left edge (uv.x = 0, cell (0,0) even -> 0.60) and cell (0,1) odd -> 0.32.
        approx_eq_rgb(
            hook.sample(make_sample(
                hook.material_id(),
                bounds,
                [0.0, 5.0],
                &payload,
            )),
            [0.60; 3],
            1e-5,
        );
        approx_eq_rgb(
            hook.sample(make_sample(
                hook.material_id(),
                bounds,
                [0.0, 15.0],
                &payload,
            )),
            [0.32; 3],
            1e-5,
        );
        // Right edge (uv.x = 1.0) -> pure linear base color.
        approx_eq_rgb(
            hook.sample(make_sample(
                hook.material_id(),
                bounds,
                [240.0, 5.0],
                &payload,
            )),
            [0.8, 0.2, 0.1],
            1e-5,
        );
        // Midpoint (uv.x = 0.5, cell (12, 0) even -> 0.60) -> 0.5 * 0.60 + 0.5 * base.
        approx_eq_rgb(
            hook.sample(make_sample(
                hook.material_id(),
                bounds,
                [120.0, 5.0],
                &payload,
            )),
            [0.70, 0.40, 0.35],
            1e-5,
        );

        // HDR linear base color (> 1.0) is preserved unclipped in sample().
        let hdr_payload = payload_bytes([3.0, 0.0, 0.0, 0.0], [2.0, 0.25, 0.1, 0.5]);
        approx_eq_rgb(
            hook.sample(make_sample(
                hook.material_id(),
                bounds,
                [240.0, 5.0],
                &hdr_payload,
            )),
            [2.0, 0.25, 0.1],
            1e-5,
        );
    }

    #[test]
    fn mode_4_checkerboard_preserves_exact_edge_parity_with_wgpu() {
        let hook = StudioColorPickerCpuMaterial::default();
        let bounds = Rect::new(0.0, 0.0, 100.0, 100.0);
        let payload = payload_bytes([4.0, 4.0, 2.0, 0.0], [0.0; 4]);

        // Exact same 6 boundary UV probes as fret-wgpu's
        // studio_materials_prepare_hdr_draws_and_preserve_checkerboard_edge_parity test.
        let uvs = [
            [0.99_f32, 0.0],
            [1.0, 0.0],
            [0.0, 0.99],
            [0.0, 1.0],
            [0.99, 0.99],
            [1.0, 1.0],
        ];
        let expected = [0.32_f32, 0.32, 0.32, 0.32, 0.60, 0.60];
        for (uv, shade) in uvs.into_iter().zip(expected) {
            let color = hook.sample(make_sample(
                hook.material_id(),
                bounds,
                [uv[0] * 100.0, uv[1] * 100.0],
                &payload,
            ));
            approx_eq_rgb(color, [shade; 3], 1e-6);
        }
    }

    #[test]
    fn malformed_short_and_non_finite_payloads_never_panic() {
        let hook = StudioColorPickerCpuMaterial::default();
        let bounds = Rect::new(0.0, 0.0, 64.0, 64.0);

        let truncated_mode3 = payload_bytes([3.0, 0.0, 0.0, 0.0], [0.0; 4]);
        let short_mode4 = [4.0_f32.to_le_bytes().as_slice()].concat();
        let nan_payload = payload_bytes(
            [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN],
            [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0],
        );
        let nan_checker = payload_bytes([4.0, f32::NAN, -5.0, 0.0], [0.0; 4]);
        let nan_okhsl = payload_bytes([1.0, f32::NAN, 0.0, 0.0], [0.0; 4]);
        let unknown_mode = payload_bytes([99.0, 120.0, 0.0, 0.0], [0.0; 4]);

        let payloads: [&[u8]; 8] = [
            &[],
            &[0x01, 0x02, 0x03],
            &truncated_mode3[..12],
            &short_mode4,
            &nan_payload,
            &nan_checker,
            &nan_okhsl,
            &unknown_mode,
        ];
        for payload in payloads {
            for point in [[0.0, 0.0], [32.0, 32.0], [64.0, 64.0]] {
                let c = hook.sample(make_sample(hook.material_id(), bounds, point, payload));
                assert!(
                    c.r.is_finite() && c.g.is_finite() && c.b.is_finite() && c.a.is_finite(),
                    "non-finite output for payload len {}: {c:?}",
                    payload.len()
                );
            }
        }

        // Empty payload defaults to mode 0 hue 0 (HSV red SV plane): top-right is red.
        approx_eq_rgb(
            hook.sample(make_sample(hook.material_id(), bounds, [64.0, 0.0], &[])),
            [1.0, 0.0, 0.0],
            1e-5,
        );

        // Degenerate bounds return transparent.
        for bad_bounds in [
            Rect::new(0.0, 0.0, 0.0, 10.0),
            Rect::new(0.0, 0.0, 10.0, -2.0),
            Rect::new(0.0, 0.0, f32::NAN, 10.0),
        ] {
            assert_eq!(
                hook.sample(make_sample(hook.material_id(), bad_bounds, [0.0, 0.0], &[])),
                Color::TRANSPARENT
            );
        }
    }

    #[test]
    fn cpu_renderer_renders_all_modes_with_rounded_clip_and_zero_unsupported_materials() {
        let width = 160u32;
        let height = 100u32;
        let mut renderer = CpuUiRenderer::new();
        renderer.set_clear_color(Color::from_srgb8(12, 16, 24, 255));
        let mat_id = register_studio_materials(&mut renderer);
        assert_ne!(mat_id, MaterialId(0));
        // Idempotent registration.
        assert_eq!(register_studio_materials(&mut renderer), mat_id);

        let mut list = DrawList::new();
        // Mode 0 (HSV SV red) inside a rounded-corner clip scope.
        let sv_rect = Rect::new(8.0, 8.0, 64.0, 64.0);
        list.push(DrawCmd::PushClip(ClipShape::new(
            sv_rect,
            Corners::all(16.0),
        )));
        list.push_material(
            sv_rect,
            mat_id,
            &payload_bytes([0.0, 0.0, 0.0, 0.0], [0.0; 4]),
            1.0,
            4,
        );
        list.push(DrawCmd::PopClip);

        // Mode 1 (OKHSL SV cyan-blue) next to it.
        list.push_material(
            Rect::new(80.0, 8.0, 64.0, 64.0),
            mat_id,
            &payload_bytes([1.0, 220.0, 0.0, 0.0], [0.0; 4]),
            1.0,
            4,
        );
        // Mode 2 (HSV hue bar) and Mode 3 (alpha bar) and Mode 4 (checkerboard) along bottom.
        list.push_material(
            Rect::new(8.0, 78.0, 48.0, 12.0),
            mat_id,
            &payload_bytes([2.0, 0.0, 0.0, 0.0], [0.0; 4]),
            1.0,
            4,
        );
        list.push_material(
            Rect::new(60.0, 78.0, 48.0, 12.0),
            mat_id,
            &payload_bytes([3.0, 0.0, 0.0, 0.0], [0.0, 0.5, 1.0, 1.0]),
            1.0,
            4,
        );
        list.push_material(
            Rect::new(112.0, 78.0, 32.0, 12.0),
            mat_id,
            &payload_bytes([4.0, 4.0, 2.0, 0.0], [0.0; 4]),
            1.0,
            4,
        );

        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        let fonts = font_resolver(|_| None);
        let stats = renderer
            .render(
                &list,
                CpuTarget::new(
                    &mut pixels,
                    width,
                    height,
                    width as usize * 4,
                    CpuPixelFormat::Rgba8Srgb,
                    1.0,
                ),
                DamageRegion::FULL,
                &fonts,
            )
            .expect("CPU studio color picker render");
        assert_eq!(stats.unsupported_materials, 0);
        assert_eq!(stats.commands_drawn, 5);

        // Rounded corner outer pixel (top-left corner of sv_rect at (8, 8)) must be clipped
        // and retain the clear color (12, 16, 24, 255).
        assert_eq!(pixel_at(&pixels, width as usize, 8, 8), [12, 16, 24, 255]);
        // Interior pixel near top-right of sv_rect (inside the rounded clip) must be reddish.
        let inner_sv = pixel_at(&pixels, width as usize, 62, 18);
        assert_eq!(inner_sv[3], 255);
        assert!(
            inner_sv[0] > 180 && inner_sv[0] > inner_sv[1] + 80,
            "expected saturated red inside HSV SV plane: {inner_sv:?}"
        );

        // Checkerboard mode 4: cell (0,0) light (0.60 linear -> ~203 sRGB) vs cell (1,0) dark (0.32 linear -> ~153 sRGB).
        let light_srgb = pixel::linear_to_srgb8(0.60);
        let dark_srgb = pixel::linear_to_srgb8(0.32);
        let cb_even = pixel_at(&pixels, width as usize, 114, 80);
        let cb_odd = pixel_at(&pixels, width as usize, 122, 80);
        assert!(
            cb_even[0].abs_diff(light_srgb) <= 1,
            "{cb_even:?} vs {light_srgb}"
        );
        assert!(
            cb_odd[0].abs_diff(dark_srgb) <= 1,
            "{cb_odd:?} vs {dark_srgb}"
        );
    }

    #[test]
    fn register_studio_materials_chains_with_existing_hook_without_clobbering() {
        let mut renderer = CpuUiRenderer::new();
        let glass_id = MaterialId(1);
        renderer.set_material_hook(Some(Box::new(LiquidGlassCpuMaterial::new(glass_id, 0.0))));

        let studio_id = register_studio_materials(&mut renderer);
        assert_ne!(studio_id, glass_id);
        assert_eq!(register_studio_materials(&mut renderer), studio_id);

        let mut list = DrawList::new();
        list.push_material(
            Rect::new(0.0, 0.0, 16.0, 16.0),
            glass_id,
            &crate::LiquidGlassParams::frosted_panel().to_payload_bytes(),
            1.0,
            4,
        );
        list.push_material(
            Rect::new(16.0, 0.0, 16.0, 16.0),
            studio_id,
            &payload_bytes([4.0, 2.0, 2.0, 0.0], [0.0; 4]),
            1.0,
            4,
        );

        let mut pixels = vec![0u8; 32 * 16 * 4];
        let fonts = font_resolver(|_| None);
        let stats = renderer
            .render(
                &list,
                CpuTarget::new(&mut pixels, 32, 16, 32 * 4, CpuPixelFormat::Rgba8Srgb, 1.0),
                DamageRegion::FULL,
                &fonts,
            )
            .expect("chained materials render");
        assert_eq!(stats.unsupported_materials, 0);
        assert_eq!(stats.commands_drawn, 2);

        // Clearing the hook resets idempotent registration state cleanly.
        renderer.set_material_hook(None);
        assert_eq!(register_studio_materials(&mut renderer), MaterialId(1));
    }
}
