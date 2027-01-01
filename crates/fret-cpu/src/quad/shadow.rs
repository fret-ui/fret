use super::{
    CLEAR, Footprint, MIN_AA, RoundBox, length,
    sdf::{Radii, corner, fit_ellipses, superellipse_edge},
};
use crate::pixel::{Pixel, premultiply, scale, src_over, unit};
use fret_render::ResolvedShadow;
use std::f32::consts::{FRAC_2_SQRT_PI, SQRT_2};

pub(super) fn paint_shadows(
    shadows: &[ResolvedShadow],
    shape: RoundBox,
    point: [f32; 2],
    footprint: Footprint,
    inset_coverage: Option<f32>,
) -> Pixel {
    let mut color = CLEAR;
    for &shadow in shadows {
        if shadow.inset() != inset_coverage.is_some()
            || shadow.color().a <= 0.0
            || shadow.color().a.is_nan()
        {
            continue;
        }
        let mask = shadow_mask(shadow, shape, point, footprint);
        let weight = match inset_coverage {
            // A sharp hole and its enclosing padding contour share the same edge coverage.
            Some(coverage) if shadow.blur() == 0.0 => (coverage - mask).max(0.0) / coverage,
            Some(_) => 1.0 - mask,
            None => mask,
        };
        color = src_over(scale(premultiply(shadow.color()), weight), color);
    }
    color
}

fn shadow_mask(
    shadow: ResolvedShadow,
    shape: RoundBox,
    point: [f32; 2],
    footprint: Footprint,
) -> f32 {
    let outset = shadow
        .spread()
        .map(|spread| if shadow.inset() { -spread } else { spread });
    let half = std::array::from_fn(|axis| shape.half[axis] + outset[axis]);
    let size = half.map(|side| 2.0 * side);
    if size.iter().any(|&side| side <= 0.0 || !side.is_finite()) {
        return 0.0;
    }
    let point = [point[0] - shadow.offset()[0], point[1] - shadow.offset()[1]];
    let spread =
        |radii: [f32; 4], axis: usize| radii.map(|radius| (radius + outset[axis]).max(0.0));
    let radii = match shape.radii {
        Radii::Circular(radii) if outset[0] == outset[1] => Radii::Circular(spread(radii, 0)),
        Radii::Circular(radii) => Radii::Elliptical([spread(radii, 0), spread(radii, 1)]),
        Radii::Elliptical([x, y]) => Radii::Elliptical([spread(x, 0), spread(y, 1)]),
    };
    if shadow.blur() > 0.0 {
        let radii = match radii {
            Radii::Circular(radii) => radii,
            Radii::Elliptical([x, y]) => std::array::from_fn(|i| x[i].min(y[i])),
        };
        return blurred_box(point, size, radii, shadow.blur(), shape.exponent);
    }
    let radii = match radii {
        Radii::Elliptical(radii) if outset != [0.0; 2] => {
            Radii::Elliptical(fit_ellipses(size, radii))
        }
        _ => radii,
    };
    RoundBox {
        half,
        radii,
        exponent: shape.exponent,
    }
    .edge(point, footprint)
    .coverage(0.0)
}

// The same Gaussian approximation and error function used by the SDF quad shader.
fn blurred_box(
    [x, y]: [f32; 2],
    [w, h]: [f32; 2],
    radii: [f32; 4],
    sigma: f32,
    corner_exponent: f32,
) -> f32 {
    let s = (sigma * SQRT_2).max(MIN_AA);
    let min_edge = w.min(h);
    let radius = radii[corner([x, y])].min(0.5 * min_edge);
    let r0 = length([radius, 1.15 * s]).min(0.5 * min_edge);
    let r1 = length([radius, 2.0 * s]).min(0.5 * min_edge);
    let exponent = 2.0 * r1 / r0.max(MIN_AA);
    let [sx, sy] = [w, h].map(|extent| extent / (2.0 * s));
    let delta = 1.25 * s * ((-sx * sx).exp() - (-sy * sy).exp());
    let [w, h] = [w + delta.min(0.0), h - delta.max(0.0)];
    let peak = (w.max(h) - 0.5 * radius) / (2.0 * s);
    let [qx, qy] = [x.abs() - 0.5 * w + r1, y.abs() - 0.5 * h + r1];
    let major = qx.max(qy).max(0.0);
    let minor = qx.min(qy).max(0.0);
    let mut outer = major;
    if minor > 0.0 {
        let ratio = minor / major;
        if ratio > 0.0 {
            outer *= (1.0 + ratio.powf(exponent)).powf(1.0 / exponent);
        }
    }
    let distance = if corner_exponent > 2.0 && radius > 0.0 && minor > 0.0 {
        superellipse_edge([qx, qy], [r1; 2], exponent + (corner_exponent - 2.0)).0
    } else {
        outer + qx.max(qy).min(0.0) - r1
    };
    unit(0.5 * erf7(peak) * (erf7((min_edge + distance) / s) - erf7(distance / s)))
}

fn erf7(input: f32) -> f32 {
    let x = input.clamp(-10.0, 10.0) * FRAC_2_SQRT_PI;
    let xx = x * x;
    let y = x + (0.24295 + (0.03395 + 0.0104 * xx) * xx) * x * xx;
    y / (1.0 + y * y).sqrt()
}

// Intersect the plateaus of every outer shadow. Besides qx <= 0 we
// require qx <= qy even on the center line, where qy is smallest. This
// keeps the signed *interior* distance independent of x as well. Use the
// shader's adjusted width, and leave a rounding margin at each endpoint.
pub(super) fn plateau(shadows: &[ResolvedShadow], shape: RoundBox, axis: usize) -> f32 {
    let mut limit = f32::INFINITY;
    for &shadow in shadows {
        let spread = shadow.spread();
        let [w, h] = std::array::from_fn(|i| 2.0 * (shape.half[i] + spread[i]));
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        if shadow.blur() <= 0.0 || !(w + h).is_finite() {
            return 0.0;
        }
        let s = (shadow.blur() * SQRT_2).max(MIN_AA);
        let [sx, sy] = [w, h].map(|side| side / (2.0 * s));
        let delta = 1.25 * s * ((-sx * sx).exp() - (-sy * sy).exp());
        let half = [w + delta.min(0.0), h - delta.max(0.0)].map(|v| v * 0.5);
        // r1 is capped at half the shorter original side for every radius.
        let margin = half[1 - axis].max(w.min(h) * 0.5);
        let width =
            half[axis] - margin - shadow.offset()[axis].abs() - 8.0 * f32::EPSILON * w.max(h);
        if !width.is_finite() || width <= 0.0 {
            return 0.0;
        }
        limit = limit.min(width);
    }
    limit
}
