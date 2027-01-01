use super::{CLEAR, MIN_AA, dot, finite_length, length};
use crate::pixel::{Pixel, lerp, linear_to_srgb, srgb_to_linear, unit};
use fret_render::{
    Color, GpuGradientPayload, GradientView, IndexedGradientInterpolation, MAX_GRADIENT_STOPS,
};
use std::f32::consts::{PI, TAU};

#[derive(Debug)]
enum GradientPosition {
    Linear { direction: [f32; 2], span: f32 },
    Radial { center: [f32; 2], radii: [f32; 2] },
    Conic { center: [f32; 2], turns: f32 },
}

impl GradientPosition {
    fn linear(angle: f32, size: [f32; 2]) -> Self {
        let (sin, cos) = finite_length(angle).sin_cos();
        let direction = [cos, sin];
        Self::Linear {
            direction,
            span: dot(direction.map(f32::abs), size).max(MIN_AA),
        }
    }

    fn radial(center: [f32; 2], radius: [f32; 2]) -> Self {
        Self::Radial {
            center: center.map(Self::normalized_coord),
            radii: radius.map(|value| Self::normalized_coord(value).max(MIN_AA)),
        }
    }

    fn conic(center: [f32; 2], start_angle: f32) -> Self {
        Self::Conic {
            center: center.map(Self::normalized_coord),
            turns: (finite_length(start_angle) / TAU).rem_euclid(1.0),
        }
    }

    fn normalized_coord(value: f32) -> f32 {
        if value.is_finite() {
            finite_length(value)
        } else {
            0.5
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct GradientStop {
    offset: f32,
    color: Pixel,
}

#[derive(Debug)]
pub(crate) struct PreparedGradient {
    position: GradientPosition,
    space: IndexedGradientInterpolation,
    stops: [GradientStop; MAX_GRADIENT_STOPS],
    count: usize,
}

impl PreparedGradient {
    pub(crate) fn new(gradient: GradientView<'_>, size: [f32; 2]) -> Option<Self> {
        let count = gradient.stops().len().min(MAX_GRADIENT_STOPS);
        if count == 0 {
            return None;
        }
        let position = match gradient {
            GradientView::Linear { angle, .. } => GradientPosition::linear(angle, size),
            GradientView::Radial { center, radius, .. } => GradientPosition::radial(center, radius),
            GradientView::Conic {
                center,
                start_angle,
                ..
            } => GradientPosition::conic(center, start_angle),
        };
        let space = gradient.color_space().into();
        let mut stops = [GradientStop::default(); MAX_GRADIENT_STOPS];
        for (index, stop) in gradient.stops()[..count].iter().enumerate() {
            let stop = GradientStop {
                offset: unit(stop.offset),
                color: gradient_color(stop.color, space),
            };
            // Stable insertion order preserves hard stops at duplicate offsets without allocating.
            let mut index = index;
            while index > 0 && stops[index - 1].offset > stop.offset {
                stops[index] = stops[index - 1];
                index -= 1;
            }
            stops[index] = stop;
        }
        Some(Self {
            position,
            space,
            stops,
            count,
        })
    }

    pub(super) fn from_payload(payload: &GpuGradientPayload, size: [f32; 2]) -> Option<Self> {
        let [kind, count, _, _] = payload.header_packed.to_le_bytes();
        let count = usize::from(count);
        if !(2..=MAX_GRADIENT_STOPS).contains(&count) {
            return None;
        }
        let center = [payload.center_x, payload.center_y];
        let position = match kind {
            0 => GradientPosition::linear(payload.angle_or_from_rad, size),
            1 => GradientPosition::radial(center, [0.5; 2]),
            2 => GradientPosition::conic(center, payload.angle_or_from_rad),
            _ => return None,
        };
        let space = payload.interpolation()?;
        let mut stops = [GradientStop::default(); MAX_GRADIENT_STOPS];
        for (i, stop) in stops[..count].iter_mut().enumerate() {
            let mut color = payload.stop_colors[i];
            let [r, g, b, alpha] = color;
            if space != IndexedGradientInterpolation::Linear && alpha > 0.0 {
                // Convert straight RGB, then weight the converted stop by alpha.
                color = gradient_color(
                    Color::from_linear(r / alpha, g / alpha, b / alpha, alpha),
                    space,
                );
            }
            *stop = GradientStop {
                offset: payload.stop_positions[i],
                color,
            };
        }
        Some(Self {
            position,
            space,
            stops,
            count,
        })
    }

    pub(crate) fn sample(&self, [x, y]: [f32; 2], [w, h]: [f32; 2]) -> Pixel {
        let amount = match self.position {
            GradientPosition::Linear { direction, span } => 0.5 + dot([x, y], direction) / span,
            GradientPosition::Radial {
                center: [cx, cy],
                radii: [rx, ry],
            } => length([(x / w + 0.5 - cx) / rx, (y / h + 0.5 - cy) / ry]),
            GradientPosition::Conic {
                center: [cx, cy],
                turns,
            } => {
                let [dx, dy] = [(x / w + 0.5 - cx) * w, (y / h + 0.5 - cy) * h];
                if dx == 0.0 && dy == 0.0 {
                    0.0
                } else {
                    let angle = dy.atan2(dx) * TAU.recip() - turns;
                    angle - angle.floor()
                }
            }
        };
        let mut left = self.stops[0];
        let mut color = left.color;
        if amount >= left.offset {
            for &right in &self.stops[1..self.count] {
                if amount < right.offset {
                    let weight = (amount - left.offset) / (right.offset - left.offset);
                    color = if self.space == IndexedGradientInterpolation::Oklch {
                        lerp_oklch(left.color, right.color, weight)
                    } else {
                        lerp(left.color, right.color, weight)
                    };
                    break;
                }
                color = right.color;
                left = right;
            }
        }
        let [r, g, b, alpha] = color;
        use IndexedGradientInterpolation::{Linear, Oklab, Oklch, Srgb};
        if self.space == Linear || alpha <= 0.0 {
            return color;
        }
        let rgb = [r, g, b].map(|channel| channel / alpha);
        let [r, g, b] = match self.space {
            Srgb => rgb.map(srgb_to_linear),
            Oklab | Oklch => oklab_to_linear(rgb).map(|channel| channel.max(0.0)),
            Linear => rgb,
        };
        [r * alpha, g * alpha, b * alpha, alpha]
    }
}

fn gradient_color(color: Color, space: IndexedGradientInterpolation) -> Pixel {
    let alpha = unit(color.a);
    if alpha == 0.0 {
        return CLEAR;
    }
    let rgb = [color.r, color.g, color.b].map(|value| if value.is_finite() { value } else { 0.0 });
    let [r, g, b] = match space {
        IndexedGradientInterpolation::Linear => rgb,
        IndexedGradientInterpolation::Srgb => rgb.map(linear_to_srgb),
        IndexedGradientInterpolation::Oklab => linear_to_oklab(rgb),
        IndexedGradientInterpolation::Oklch => fret_render::oklch_gradient_stop(rgb),
    };
    [r * alpha, g * alpha, b * alpha, alpha]
}

fn lerp_oklch(from: Pixel, to: Pixel, weight: f32) -> Pixel {
    let [chroma_from, chroma_to] = [from, to].map(|[_, a, b, _]| a.hypot(b));
    let mut hue_from = if chroma_from > 0.0 {
        from[2].atan2(from[1])
    } else {
        0.0
    };
    let mut hue_to = if chroma_to > 0.0 {
        to[2].atan2(to[1])
    } else {
        0.0
    };
    // An achromatic or transparent stop borrows the other stop's hue.
    if chroma_from <= 0.0 {
        hue_from = hue_to;
    }
    if chroma_to <= 0.0 {
        hue_to = hue_from;
    }
    let mut delta = hue_to - hue_from;
    if delta > PI {
        delta -= TAU;
    } else if delta < -PI {
        delta += TAU;
    }
    // Deterministic tie-break near ±π absorbs tiny atan2 ULP differences between CPU and WGSL.
    if delta.abs() >= PI - 1.0e-5 {
        delta = PI;
    }
    let (sin, cos) = (hue_from + delta * weight).sin_cos();
    let [lightness, chroma, _, alpha] = lerp(
        [from[0], chroma_from, 0.0, from[3]],
        [to[0], chroma_to, 0.0, to[3]],
        weight,
    );
    [lightness, chroma * cos, chroma * sin, alpha]
}

fn linear_to_oklab([r, g, b]: [f32; 3]) -> [f32; 3] {
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn oklab_to_linear([l, a, b]: [f32; 3]) -> [f32; 3] {
    let [l, m, s] = [
        l + 0.396_337_78 * a + 0.215_803_76 * b,
        l - 0.105_561_346 * a - 0.063_854_17 * b,
        l - 0.089_484_18 * a - 1.291_485_5 * b,
    ]
    .map(|root| root * root * root);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}
