use super::{
    Footprint, MIN_AA, RoundBox, length, normal_width,
    sdf::{Edge, Radii, corner},
    unit,
};
use fret_render::QuadPattern;
use std::f32::consts::{FRAC_PI_2, TAU};

pub(super) fn underline_pattern_coverage(
    pattern: QuadPattern,
    [px, py]: [f32; 2],
    [w, h]: [f32; 2],
    footprint: Footprint,
    crisp: bool,
) -> f32 {
    let packed = pattern.pack_params();
    let (period, thickness) = QuadPattern::unpack_params(packed);
    let period = period.max(0.5);
    let thickness = thickness.max(0.25);
    let half_thick = 0.5 * thickness;
    let u = px + 0.5 * w;
    let cap_aa = normal_width([1.0, 0.0], footprint);
    let cap_cov = Edge {
        distance: px.abs() - 0.5 * w,
        aa: cap_aa,
    }
    .coverage(0.0, crisp);
    let band_aa = normal_width([0.0, 1.0], footprint);
    let band_cov = Edge {
        distance: py.abs() - 0.5 * h,
        aa: band_aa,
    }
    .coverage(0.0, crisp);
    let box_cov = cap_cov * band_cov;
    if box_cov <= 0.0 {
        return 0.0;
    }
    match pattern {
        QuadPattern::Solid => box_cov,
        QuadPattern::WavyUnderline { .. } => {
            // Cap amplitude relative to period so degenerate high-curvature ratios cannot
            // produce tangent-line ghost lobes, and multiply by vertical band AA coverage so
            // ink never bleeds into OUTSET_AA_FLAG padding.
            let amp = (0.5 * h - half_thick).max(0.0).min(0.35 * period);
            let k = TAU / period;
            let (sin_t, cos_t) = (k * u).sin_cos();
            let y_wave = amp * sin_t;
            let slope = amp * k * cos_t;
            let inv_norm = (1.0 + slope * slope).sqrt().recip();
            let dist = (py - y_wave).abs() * inv_norm - half_thick;
            let normal = [-slope * inv_norm, inv_norm];
            let aa = normal_width(normal, footprint);
            Edge { distance: dist, aa }.coverage(0.0, crisp) * box_cov
        }
        QuadPattern::DottedUnderline { .. } => {
            let cell_x = u - ((u / period).floor() + 0.5) * period;
            let dist = length([cell_x, py]);
            let normal = if dist > MIN_AA {
                [cell_x / dist, py / dist]
            } else {
                [1.0, 0.0]
            };
            let aa = normal_width(normal, footprint);
            Edge {
                distance: dist - half_thick,
                aa,
            }
            .coverage(0.0, crisp)
                * box_cov
        }
        QuadPattern::DashedUnderline { .. } => {
            let cell_x = u - ((u / period).floor() + 0.5) * period;
            let dash_half = 0.3 * period;
            let dx_cov = Edge {
                distance: cell_x.abs() - dash_half,
                aa: cap_aa,
            }
            .coverage(0.0, crisp);
            let dy_cov = Edge {
                distance: py.abs() - half_thick,
                aa: band_aa,
            }
            .coverage(0.0, crisp);
            dx_cov.min(dy_cov) * box_cov
        }
    }
}

pub(super) fn dash_coverage(
    [x, y]: [f32; 2],
    shape: RoundBox,
    min_period: f32,
    aa: f32,
    crisp: bool,
) -> f32 {
    let Radii::Circular(radii) = shape.radii else {
        return 1.0;
    };
    let [tl, tr, br, bl] = radii;
    let [hw, hh] = shape.half;
    let [w, h] = [2.0 * hw, 2.0 * hh];
    let lengths = [w - (tl + tr), h - (tr + br), w - (br + bl), h - (bl + tl)];
    let arc = if shape.exponent > 2.0 {
        let diagonal = 0.5_f32.powf(1.0 / shape.exponent);
        FRAC_PI_2 + 2.0 * (length([1.0 - diagonal, diagonal]) - 0.765_366_85)
    } else {
        FRAC_PI_2
    };
    let right_start = lengths[0] + arc * tr;
    let bottom_start = right_start + lengths[1] + arc * br;
    let left_start = bottom_start + lengths[2] + arc * bl;
    let starts = [0.0, right_start, bottom_start, left_start];
    let ends = std::array::from_fn::<_, 4, _>(|i| starts[i] + lengths[i]);
    let perimeter = ends[3] + arc * tl;
    let c = corner([x, y]);
    let edge = [x.abs() - hw, y.abs() - hh];
    let [qx, qy] = edge.map(|distance| distance + radii[c]);
    let along = if qx > 0.0 && qy > 0.0 {
        let mut angle = qy.atan2(qx);
        if shape.exponent > 2.0 {
            angle *= arc / FRAC_PI_2;
        }
        let angle = if c.is_multiple_of(2) {
            angle
        } else {
            arc - angle
        };
        ends[(c + 3) % 4] + angle * radii[c]
    } else {
        let [px, py] = [x + hw, y + hh];
        let (side, t) = if edge[1] >= edge[0] {
            if y < 0.0 {
                (0, px - tl)
            } else {
                (2, w - br - px)
            }
        } else if x >= 0.0 {
            (1, py - tr)
        } else {
            (3, h - bl - py)
        };
        starts[side] + t.clamp(0.0, lengths[side])
    };
    let count = (perimeter / min_period).round_ties_even().max(1.0);
    let period = (perimeter / count).max(MIN_AA);
    let phase = ((along / period + 0.5).fract() - 0.5).abs();
    if crisp {
        f32::from(phase <= 0.3)
    } else {
        unit(0.5 - (phase - 0.3) * period / aa)
    }
}
