use super::{Footprint, centered, length, normal_width, unit};
use fret_render::{ClipContour, Rect};

#[derive(Debug, Clone, Copy)]
pub(crate) struct RoundBox {
    pub(super) half: [f32; 2],
    pub(super) radii: Radii,
    pub(super) exponent: f32,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Radii {
    Circular([f32; 4]),
    Elliptical([[f32; 4]; 2]),
}

impl RoundBox {
    pub(crate) fn coverage(
        self,
        rect: Rect,
        point: [f32; 2],
        footprint: Footprint,
        crisp: bool,
    ) -> f32 {
        self.edge(centered(point, rect, self.half), footprint)
            .coverage(0.0, crisp)
    }

    pub(crate) fn from_clip(contour: ClipContour<'_>) -> Self {
        let size = [contour.bounds.width, contour.bounds.height];
        let radii = if contour.is_elliptical() {
            let [lr, tb] = contour.insets;
            let [left, right, top, bottom] = [lr, lr >> 16, tb, tb >> 16].map(decode_inset);
            let horizontal = [left, right, right, left];
            let vertical = [top, top, bottom, bottom];
            Radii::Elliptical(fit_ellipses(
                size,
                [
                    std::array::from_fn(|i| (contour.radii[i] - horizontal[i]).max(0.0)),
                    std::array::from_fn(|i| (contour.radii[i] - vertical[i]).max(0.0)),
                ],
            ))
        } else {
            Radii::Circular(contour.radii)
        };
        Self {
            half: size.map(|side| 0.5 * side),
            radii,
            exponent: fret_render::corner_exponent(contour.corner_smoothing),
        }
    }

    pub(super) fn edge(self, point: [f32; 2], footprint: Footprint) -> Edge {
        match self.radii {
            Radii::Circular(radii) => round_edge(point, self.half, radii, self.exponent, footprint),
            Radii::Elliptical(radii) => {
                ellipse_edge(point, self.half, radii, self.exponent, footprint)
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Edge {
    pub(super) distance: f32,
    pub(super) aa: f32,
}

impl Edge {
    pub(super) fn coverage(self, outset: f32, crisp: bool) -> f32 {
        if crisp {
            f32::from(self.distance <= outset)
        } else {
            unit(0.5 - (self.distance - outset) / self.aa)
        }
    }
}

pub(super) fn corner([x, y]: [f32; 2]) -> usize {
    match (x >= 0.0, y >= 0.0) {
        (false, false) => 0,
        (true, false) => 1,
        (true, true) => 2,
        (false, true) => 3,
    }
}

// The scaled L^n radius divided by its gradient magnitude gives a unit-slope SDF
// on the boundary. Keep this normalization in sync with fret_superellipse_edge.
pub(super) fn superellipse_edge(q: [f32; 2], r: [f32; 2], exponent: f32) -> (f32, [f32; 2]) {
    let shortest = r[0].min(r[1]);
    let weights = r.map(|radius| shortest / radius);
    let scaled = std::array::from_fn::<_, 2, _>(|i| q[i] * weights[i]);
    let span = scaled[0].max(scaled[1]);
    if span <= 0.0 {
        return (-shortest, [1.0, 0.0]);
    }
    let unit = scaled.map(|value| value / span);
    let [x, y] = unit.map(|value| value.powf(exponent));
    let norm = (x + y).powf(1.0 / exponent);
    let gradient = std::array::from_fn(|i| (unit[i] / norm).powf(exponent - 1.0) * weights[i]);
    let magnitude = length(gradient).max(1e-20);
    (
        (span * norm - shortest) / magnitude,
        gradient.map(|value| value / magnitude),
    )
}

#[inline]
pub(super) fn round_edge(
    [x, y]: [f32; 2],
    [hw, hh]: [f32; 2],
    radii: [f32; 4],
    exponent: f32,
    footprint: Footprint,
) -> Edge {
    let radius = radii[corner([x, y])].min(hw.min(hh));
    let qx = x.abs() - hw + radius;
    let qy = y.abs() - hh + radius;
    let (distance, normal) = if exponent > 2.0 && radius > 0.0 && qx > 0.0 && qy > 0.0 {
        let (distance, [nx, ny]) = superellipse_edge([qx, qy], [radius; 2], exponent);
        (distance, [signed(nx, x), signed(ny, y)])
    } else if qx > 0.0 && qy > 0.0 {
        let hypotenuse = length([qx, qy]);
        (
            hypotenuse - radius,
            [signed(qx / hypotenuse, x), signed(qy / hypotenuse, y)],
        )
    } else if qx > qy {
        (qx - radius, [1.0, 0.0])
    } else {
        (qy - radius, [0.0, 1.0])
    };
    Edge {
        distance,
        aa: normal_width(normal, footprint),
    }
}

fn ellipse_edge(
    point: [f32; 2],
    half: [f32; 2],
    [rx, ry]: [[f32; 4]; 2],
    exponent: f32,
    footprint: Footprint,
) -> Edge {
    let [w, h] = half.map(|side| 2.0 * side);
    let [x, y] = [point[0] + half[0], point[1] + half[1]];
    let dx = [x, w - x, w - x, x];
    let dy = [y, y, h - y, h - y];
    let mut edge = round_edge(point, half, [0.0; 4], 2.0, footprint);
    let min_radius = (1e-6 * w.max(h)).max(1e-18);
    for i in 0..4 {
        let [x, y] = [rx[i], ry[i]];
        let [qx, qy] = [x - dx[i], y - dy[i]];
        if !(x > 0.0 && y > 0.0 && qx > 0.0 && qy > 0.0) {
            continue;
        }
        let shortest = x.min(y);
        let (distance, nx, ny) = if exponent > 2.0 {
            let (distance, [nx, ny]) = superellipse_edge([qx, qy], [x, y], exponent);
            (distance, nx, ny)
        } else if shortest <= min_radius {
            // Scale by the short radius before normalizing a thin ellipse's normal.
            let [wx, wy] = [shortest / x, shortest / y];
            let [sx, sy] = [qx * wx, qy * wy];
            let span = sx.max(sy).max(1e-20);
            let [ux, uy] = [sx / span, sy / span];
            let radius = length([ux, uy]);
            let [gx, gy] = [ux * wx, uy * wy];
            let magnitude = length([gx, gy]).max(1e-20);
            (
                (span * radius - shortest) * (radius / magnitude),
                gx / magnitude,
                gy / magnitude,
            )
        } else {
            let [ux, uy] = [qx / x, qy / y];
            let radius = length([ux, uy]);
            let [gx, gy] = [ux / x, uy / y];
            let magnitude = length([gx, gy]);
            (
                radius * (radius - 1.0) / magnitude,
                gx / magnitude,
                gy / magnitude,
            )
        };
        if distance > edge.distance {
            let normal = [
                if i == 1 || i == 2 { nx } else { -nx },
                if i >= 2 { ny } else { -ny },
            ];
            edge = Edge {
                distance,
                aa: normal_width(normal, footprint),
            };
        }
    }
    edge
}

pub(super) fn fit_ellipses([width, height]: [f32; 2], [x, y]: [[f32; 4]; 2]) -> [[f32; 4]; 2] {
    let span_x = (x[0] + x[1]).max(x[2] + x[3]).max(1e-20);
    let span_y = (y[0] + y[3]).max(y[1] + y[2]).max(1e-20);
    let scale = (width / span_x).min(height / span_y).min(1.0);
    [x, y].map(|axis| axis.map(|radius| radius * scale))
}

fn decode_inset(bits: u32) -> f32 {
    // ClipBox packs nonnegative binary16 insets. Subnormals are multiples of 2^-24.
    let bits = bits & 0xffff;
    if bits < 0x0400 {
        bits as f32 / 16_777_216.0
    } else {
        f32::from_bits((bits << 13) + (112 << 23))
    }
}

fn signed(value: f32, source: f32) -> f32 {
    if source >= 0.0 { value } else { -value }
}

impl RoundBox {
    pub(super) fn radius_bounds(self) -> (f32, bool) {
        match self.radii {
            Radii::Circular(r) => (r.into_iter().fold(0.0, f32::max), r == [r[0]; 4]),
            Radii::Elliptical(r) => (r.into_iter().flatten().fold(0.0, f32::max), true),
        }
    }
}
