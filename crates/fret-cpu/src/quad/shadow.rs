use super::{
    CLEAR, Footprint, MIN_AA, RoundBox, length,
    sdf::{Radii, corner, fit_ellipses, superellipse_edge},
};
use crate::pixel::{Pixel, premultiply, scale, src_over, unit};
use fret_render::ResolvedShadow;
use std::f32::consts::{FRAC_2_SQRT_PI, SQRT_2};
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct PreparedShadow {
    offset: [f32; 2],
    color: Pixel,
    pub(super) inset: bool,
    mask: Mask,
}

#[derive(Debug, Clone, Copy, Default)]
enum Mask {
    #[default]
    Empty,
    Sharp(RoundBox),
    Blurred(BlurredBox),
}

#[derive(Debug, Clone, Copy)]
struct BlurredBox {
    half_adj: [f32; 2],
    min_edge: f32,
    inv_s: f32,
    corners: [BlurredCorner; 4],
}

#[derive(Debug, Clone, Copy)]
struct BlurredCorner {
    r1: f32,
    exponent: f32,
    inv_exponent: f32,
    half_erf_peak: f32,
    corner_exponent: f32,
}

impl PreparedShadow {
    pub(super) fn new(shadow: ResolvedShadow, shape: RoundBox) -> Self {
        let inset = shadow.inset();
        let outset = shadow.spread().map(|s| if inset { -s } else { s });
        let half = std::array::from_fn(|axis| shape.half[axis] + outset[axis]);
        let size = half.map(|side| 2.0 * side);
        let spread = |radii: [f32; 4], axis: usize| radii.map(|r| (r + outset[axis]).max(0.0));
        let radii = match shape.radii {
            Radii::Circular(radii) if outset[0] == outset[1] => Radii::Circular(spread(radii, 0)),
            Radii::Circular(radii) => Radii::Elliptical([spread(radii, 0), spread(radii, 1)]),
            Radii::Elliptical([x, y]) => Radii::Elliptical([spread(x, 0), spread(y, 1)]),
        };
        // A collapsed inset hole still covers the entire padding box.
        let mask = if size.iter().any(|&side| side <= 0.0 || !side.is_finite()) {
            Mask::Empty
        } else if shadow.blur() > 0.0 {
            let radii = match radii {
                Radii::Circular(radii) => radii,
                Radii::Elliptical([x, y]) => std::array::from_fn(|i| x[i].min(y[i])),
            };
            Mask::Blurred(BlurredBox::new(size, radii, shadow.blur(), shape.exponent))
        } else {
            let radii = match radii {
                Radii::Elliptical(radii) if outset != [0.0; 2] => {
                    Radii::Elliptical(fit_ellipses(size, radii))
                }
                _ => radii,
            };
            Mask::Sharp(RoundBox {
                half,
                radii,
                exponent: shape.exponent,
            })
        };
        Self {
            offset: shadow.offset(),
            color: premultiply(shadow.color()),
            inset,
            mask,
        }
    }

    pub(super) fn blurred_outer(&self) -> bool {
        !self.inset && matches!(self.mask, Mask::Blurred(_))
    }
}

pub(super) fn paint_shadows(
    shadows: &[PreparedShadow],
    point: [f32; 2],
    footprint: Footprint,
    inset_coverage: Option<f32>,
    crisp: bool,
) -> Pixel {
    let mut color = CLEAR;
    for shadow in shadows {
        if shadow.inset != inset_coverage.is_some() || shadow.color[3] == 0.0 {
            continue;
        }
        let p = [point[0] - shadow.offset[0], point[1] - shadow.offset[1]];
        let mask = match &shadow.mask {
            Mask::Empty => 0.0,
            Mask::Sharp(shape) => shape.edge(p, footprint).coverage(0.0, crisp),
            Mask::Blurred(shape) => shape.coverage(p),
        };
        let weight = match inset_coverage {
            // A sharp hole and its enclosing padding contour share the same edge coverage.
            Some(coverage) if matches!(shadow.mask, Mask::Sharp(_)) => {
                (coverage - mask).max(0.0) / coverage
            }
            Some(_) => 1.0 - mask,
            None => mask,
        };
        color = src_over(scale(shadow.color, weight), color);
    }
    color
}

impl BlurredBox {
    fn new([w, h]: [f32; 2], radii: [f32; 4], sigma: f32, corner_exponent: f32) -> Self {
        let s = (sigma * SQRT_2).max(MIN_AA);
        let min_edge = w.min(h);
        let [sx, sy] = [w, h].map(|extent| extent / (2.0 * s));
        let delta = 1.25 * s * ((-sx * sx).exp() - (-sy * sy).exp());
        let [w, h] = [w + delta.min(0.0), h - delta.max(0.0)];
        let corners = radii.map(|radius| {
            let radius = radius.min(0.5 * min_edge);
            let r0 = length([radius, 1.15 * s]).min(0.5 * min_edge);
            let r1 = length([radius, 2.0 * s]).min(0.5 * min_edge);
            let exponent = 2.0 * r1 / r0.max(MIN_AA);
            let peak = (w.max(h) - 0.5 * radius) / (2.0 * s);
            BlurredCorner {
                r1,
                exponent,
                inv_exponent: exponent.recip(),
                half_erf_peak: 0.5 * erf7(peak),
                corner_exponent: if corner_exponent > 2.0 && radius > 0.0 {
                    exponent + (corner_exponent - 2.0)
                } else {
                    0.0
                },
            }
        });
        Self {
            half_adj: [0.5 * w, 0.5 * h],
            min_edge,
            inv_s: s.recip(),
            corners,
        }
    }

    #[inline]
    fn coverage(&self, [x, y]: [f32; 2]) -> f32 {
        let c = self.corners[corner([x, y])];
        let qx = x.abs() - self.half_adj[0] + c.r1;
        let qy = y.abs() - self.half_adj[1] + c.r1;
        let major = qx.max(qy);
        let minor = qx.min(qy);
        let distance = if minor <= 0.0 {
            major - c.r1
        } else if c.corner_exponent > 0.0 {
            superellipse_edge([qx, qy], [c.r1; 2], c.corner_exponent).0
        } else {
            major * (1.0 + (minor / major).powf(c.exponent)).powf(c.inv_exponent) - c.r1
        };
        unit(
            c.half_erf_peak
                * (sample_erf7((self.min_edge + distance) * self.inv_s)
                    - sample_erf7(distance * self.inv_s)),
        )
    }
}

fn erf7(input: f32) -> f32 {
    let x = input.clamp(-10.0, 10.0) * FRAC_2_SQRT_PI;
    let xx = x * x;
    let y = x + (0.24295 + (0.03395 + 0.0104 * xx) * xx) * x * xx;
    y / (1.0 + y * y).sqrt()
}

// Tabulate the shader's odd function once. Beyond six the tail rounds to
// one, and linear interpolation avoids two square roots per fringe pixel.
#[inline]
fn sample_erf7(x: f32) -> f32 {
    const STEP: usize = 1024;
    static TABLE: LazyLock<[f32; 6 * STEP + 1]> =
        LazyLock::new(|| std::array::from_fn(|i| erf7(i as f32 / STEP as f32)));
    let t = x.abs() * STEP as f32;
    if t >= (6 * STEP) as f32 {
        return 1.0f32.copysign(x);
    }
    let i = t as usize;
    let table = &*TABLE;
    (table[i] + (table[i + 1] - table[i]) * (t - i as f32)).copysign(x)
}

// Intersect the plateaus of every outer shadow. Require qx <= 0 and
// qx <= qy even on the center line so the interior is constant too.
pub(super) fn plateau(shadows: &[PreparedShadow], axis: usize) -> f32 {
    let mut limit = f32::INFINITY;
    for shadow in shadows {
        let shape = match &shadow.mask {
            Mask::Empty => continue,
            Mask::Sharp(_) => return 0.0,
            Mask::Blurred(shape) => shape,
        };
        let half = shape.half_adj;
        let margin = half[1 - axis].max(shape.min_edge * 0.5);
        let width = half[axis]
            - margin
            - shadow.offset[axis].abs()
            - 16.0 * f32::EPSILON * half[0].max(half[1]);
        if !width.is_finite() || width <= 0.0 {
            return 0.0;
        }
        limit = limit.min(width);
    }
    limit
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        pixel::dither_srgb,
        quad::{Dither, Quad},
    };
    use fret_render::{
        BorderWidths, BoxShadow, Color, Corners, DrawList, QuadDecoration, QuadPaint, Rect,
    };

    #[test]
    fn interpolated_erf_tracks_shader_through_both_tails() {
        for i in -100_000..=100_000 {
            let x = i as f32 / 10_000.0;
            assert!((sample_erf7(x) - erf7(x)).abs() < 4.0e-7, "{x}");
        }
    }

    #[test]
    fn shadowed_card_edge_matches_generic_color_and_dither() {
        for (alpha, opacity, border, offset) in [
            (1.0, 1.0, 0.0, [0.0, 3.0]),
            (1.0, 0.7, 1.5, [-3.25, 1.25]),
            (1.0, 1.0, 2.0, [-1.0, 3.0]),
            (0.5, 1.0, 2.0, [4.5, -3.0]),
            (0.3, 0.6, 0.0, [-0.5, -1.0]),
        ] {
            let mut list = DrawList::new();
            let mut deco = QuadDecoration::default();
            for (delta, spread, color) in [
                (offset, 1.0, Color::BLACK),
                ([1.25, -0.5], -0.5, Color::WHITE),
            ] {
                deco.shadows.push(BoxShadow::new(
                    delta,
                    2.5,
                    spread,
                    color.modulate_alpha(0.4),
                    false,
                ));
            }
            let paint = QuadPaint::default().with(|p| {
                p.decoration = Some(list.push_decoration(&deco));
                p.corners = Corners {
                    top_left: 3.5,
                    bottom_right: 6.0,
                    ..Corners::all(4.0)
                };
                p.border_color =
                    Color::from_srgb8(12, 128, 240, if alpha == 1.0 { 255 } else { 167 });
            });
            list.push_quad(
                Rect::new(12.25, 12.5, 38.0, 18.25),
                Color::from_linear(0.1, 0.4, 0.3, alpha),
                BorderWidths::all(border),
                opacity,
                paint,
            );
            let mut styles = Vec::new();
            let quad = Quad::new(
                &list,
                &list.commands()[0],
                None,
                [[0.75, 0.0], [0.0, 1.0]],
                |_| true,
                &mut styles,
            )
            .unwrap();
            let style = quad.style(&styles);
            let edge = quad.card_edge(style, Dither::Output).unwrap();
            for y in 0..44 {
                for x in 0..86 {
                    let point = [(x as f32 + 0.5) * 0.75, y as f32 + 0.5];
                    let expected = quad.paint_clipped(style, point, 1.0, 1.0, false);
                    let (actual, dither) = edge.paint(point, false);
                    assert_eq!(actual, expected, "{point:?}");
                    let actual = if dither {
                        dither_srgb(actual, x, y)
                    } else {
                        actual
                    };
                    assert_eq!(actual, dither_srgb(expected, x, y));
                }
            }
        }
    }
}
