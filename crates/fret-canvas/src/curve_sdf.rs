//! Analytic cubic strokes for the existing quad material ABI.

use fret_render::{Color, DrawList, MaterialId, Rect, StrokeLineCap};

use super::geometry::{
    Bounds, Point, Wide, cross, cubic_point, cubic_tight_bounds, dot, lerp, narrow, normal, offset,
    sub, unit, wide,
};

#[cfg(test)]
mod tests;

/// Append to `fret_render::QUAD_SHADER_PRELUDE`. Register `vs_main` / `fs_main` as a
/// batchable triangle strip with premultiplied blending and shader clipping.
pub const CURVE_SDF_SHADER_WGSL: &str = include_str!("curve_sdf.wgsl");

const MAX_PIECES: u32 = 64;
const QUADRATIC_ERROR: f64 = 0.048_112_522_432_468_82;
const ERROR_PX: f64 = 1.0 / 32.0;

/// One cubic's surface-local control points, stroke width, cap and linear RGBA16F tint.
/// A join instance uses the same four points for its convex outline.
/// The 48-byte encoding fits in Fret's existing inline material payload.
/// Subpixel attenuation assumes uniform scaling matching `scale_factor`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct SdfCurveInstance {
    points: [Point; 4],
    half_width: f32,
    cap: u32,
    color: [u32; 2],
}

const _: () = assert!(size_of::<SdfCurveInstance>() == 48);

impl SdfCurveInstance {
    /// Byte length of one inline curve material payload.
    pub const BYTE_SIZE: usize = 48;

    /// Packs a stroke from surface-local controls and width. Inputs must be finite with positive width.
    pub fn new(points: [[f32; 2]; 4], width: f32, cap: StrokeLineCap, tint: Color) -> Option<Self> {
        if !width.is_finite()
            || width <= 0.0
            || !points.into_iter().flatten().all(f32::is_finite)
            || !tint.to_array().into_iter().all(f32::is_finite)
        {
            return None;
        }
        let pack = |low, high| u32::from(half_bits(low)) | (u32::from(half_bits(high)) << 16);
        Some(Self {
            points,
            half_width: width * 0.5,
            cap: match cap {
                StrokeLineCap::Round => 0,
                StrokeLineCap::Butt => 1,
                StrokeLineCap::Square => 2,
            },
            color: [pack(tint.r, tint.g), pack(tint.b, tint.a.clamp(0.0, 1.0))],
        })
    }

    /// Fills the outside corner between two butt-capped strokes. Uses a bevel when the miter
    /// would overshoot `miter_limit` times the half-width. Straight runs need no join instance.
    pub fn miter_join(
        previous: [f32; 2],
        joint: [f32; 2],
        next: [f32; 2],
        width: f32,
        miter_limit: f32,
        tint: Color,
    ) -> Option<Self> {
        if !miter_limit.is_finite() {
            return None;
        }
        let center = wide(joint);
        let incoming = unit(sub(center, wide(previous)))?;
        let outgoing = unit(sub(wide(next), center))?;
        let turn = cross(incoming, outgoing);
        if turn.abs() <= 1e-6 {
            return None;
        }
        let radius = f64::from(width) * 0.5 * -turn.signum();
        let first = normal(incoming);
        let second = normal(outgoing);
        let outer_first = offset(center, first, radius);
        let outer_second = offset(center, second, radius);
        let ratio = (2.0 / (1.0 + dot(incoming, outgoing))).sqrt();
        let tip = if ratio <= f64::from(miter_limit.max(1.0)) {
            let bisector = unit(offset(first, second, 1.0))?;
            offset(center, bisector, radius * ratio)
        } else {
            outer_second
        };
        let mut join = Self::new(
            [
                joint,
                narrow(outer_first),
                narrow(tip),
                narrow(outer_second),
            ],
            width,
            StrokeLineCap::Round,
            tint,
        )?;
        join.cap = 3;
        Some(join)
    }

    /// Serializes the instance in little-endian order for the quad shader.
    pub fn material_payload(self) -> [u8; Self::BYTE_SIZE] {
        let mut bytes = [0; Self::BYTE_SIZE];
        let words = self.points.into_iter().flatten().map(f32::to_bits).chain([
            self.half_width.to_bits(),
            self.cap,
            self.color[0],
            self.color[1],
        ]);
        for (destination, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *destination = word.to_le_bytes();
        }
        bytes
    }

    /// Bounds the cubic's extrema or the join polygon, including caps and the AA fringe.
    pub fn bounds(self, scale_factor: f32) -> Option<Rect> {
        let scale = physical_scale(scale_factor);
        let points = self.points.map(wide);
        let (bounds, width) = if self.cap == 3 {
            (Bounds::points(points)?, 0.0)
        } else {
            let radius = f64::from(self.half_width).max(0.5 / scale);
            let width = if self.cap == 2 {
                radius * std::f64::consts::SQRT_2
            } else {
                radius
            };
            (cubic_tight_bounds(points)?, width)
        };
        bounds.expanded(width + 2.0 / scale).rect()
    }

    /// Appends a four-vertex material draw if the instance has representable surface bounds.
    pub fn emit(self, out: &mut DrawList, material: MaterialId, scale_factor: f32) -> bool {
        self.emit_with_opacity(out, material, scale_factor, 1.0)
    }

    /// Emits a curve with an additional opacity multiplier, skipping invisible or invalid draws.
    pub fn emit_with_opacity(
        self,
        out: &mut DrawList,
        material: MaterialId,
        scale_factor: f32,
        opacity: f32,
    ) -> bool {
        if !opacity.is_finite() || opacity <= 0.0 {
            return false;
        }
        let Some(bounds) = self.bounds(scale_factor) else {
            return false;
        };
        out.try_push_material(
            bounds,
            material,
            &self.material_payload(),
            opacity.min(1.0),
            4,
        )
        .is_ok()
    }

    /// Emits a curve whose rasterized quad is intersected with `clip_rect`, keeping
    /// shader fragment work within the visible region while evaluating exact world coordinates.
    pub fn emit_clipped_with_opacity(
        self,
        out: &mut DrawList,
        material: MaterialId,
        scale_factor: f32,
        clip_rect: Rect,
        opacity: f32,
    ) -> bool {
        if !opacity.is_finite() || opacity <= 0.0 {
            return false;
        }
        let Some(clipped) = self
            .bounds(scale_factor)
            .and_then(|bounds| bounds.intersection(clip_rect))
        else {
            return false;
        };
        out.try_push_material(
            clipped,
            material,
            &self.material_payload(),
            opacity.min(1.0),
            4,
        )
        .is_ok()
    }

    /// CPU oracle for the shader's piecewise analytic stroke. Each quadratic is evaluated at
    /// all stationary distances and endpoints. For ordinary surface sizes the cubic reduction
    /// has at most 1/32 physical pixel of error. Subdivision is capped for extreme coordinates.
    pub fn signed_distance(self, point: [f32; 2], scale_factor: f32) -> f32 {
        let query = wide(point);
        let points = self.points.map(|point| sub(wide(point), query));
        if self.cap == 3 {
            return join_distance(points) as f32;
        }
        let [start, first, second, end] = points;
        let radius = f64::from(self.half_width);
        let tangents = if self.cap == 0 {
            [None; 2]
        } else {
            let tangent = |endpoint, neighbors: [Wide; 3]| {
                neighbors
                    .into_iter()
                    .find_map(|point| unit(sub(point, endpoint)))
            };
            [
                tangent(start, [first, second, end]),
                tangent(end, [second, first, start]),
            ]
        };
        let constraints = [
            tangents[0].filter(|_| start == first),
            tangents[1].filter(|_| end == second),
        ];
        let cubic = offset(sub(end, start), sub(first, second), 3.0);
        let third_difference = cubic[0].hypot(cubic[1]);
        let constrained = constraints != [None; 2];
        // The ray projection can move the fitted control by a quarter of the piece's
        // third difference. Reserve another 1/32 of it for a positive handle.
        let error = QUADRATIC_ERROR + if constrained { 0.140625 } else { 0.0 };
        let pieces = ((error * third_difference * physical_scale(scale_factor) / ERROR_PX)
            .cbrt()
            .ceil() as u32)
            .clamp(1, MAX_PIECES);
        let min_handle = third_difference / (32.0 * f64::from(pieces).powi(3));
        stroke_distance(
            points,
            pieces,
            radius,
            tangents,
            constraints,
            min_handle,
            self.cap == 2,
        ) as f32
    }

    /// Tests a surface-local point against the stroke with optional extra logical-pixel slop.
    pub fn hit_test(self, point: [f32; 2], scale_factor: f32, slop: f32) -> bool {
        point.into_iter().all(f32::is_finite)
            && self.signed_distance(point, scale_factor) <= slop.max(0.0)
    }

    /// Coverage for a one-physical-pixel footprint. Hairlines use that minimum width
    /// with proportional opacity. The shader derives its footprint under nonuniform
    /// and perspective transforms.
    pub fn coverage(self, point: [f32; 2], scale_factor: f32) -> f32 {
        let scale = physical_scale(scale_factor) as f32;
        let mut stroke = self;
        let pixel = scale.recip().max(1e-5);
        let attenuation = (2.0 * self.half_width / pixel).clamp(0.0, 1.0);
        if self.cap != 3 {
            stroke.half_width = self.half_width.max(0.5 * pixel);
        }
        (0.5 - stroke.signed_distance(point, scale_factor) * scale).clamp(0.0, 1.0) * attenuation
    }
}

fn physical_scale(scale_factor: f32) -> f64 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        f64::from(scale_factor)
    } else {
        1.0
    }
}

fn stroke_distance(
    points: [Wide; 4],
    pieces: u32,
    radius: f64,
    tangents: [Option<Wide>; 2],
    constraints: [Option<Wide>; 2],
    min_handle: f64,
    square: bool,
) -> f64 {
    let endpoints = [points[0], points[3]];
    let extension = if square { radius } else { 0.0 };
    if let Some(distance) = monotone_line_distance(points, radius, extension, tangents[0].is_none())
    {
        return distance;
    }
    let mut best = f64::INFINITY;
    for (endpoint, tangent) in endpoints.into_iter().zip(tangents) {
        best = best.min(cap_distance(endpoint, tangent, radius, extension));
    }
    best = interior_distance(points, pieces, radius, best, constraints, min_handle, None);

    // A visible cap face can be the nearest boundary from inside the stroke.
    // Test the projection on the finite face so a fold covering it has no AA seam.
    for (index, (endpoint, tangent)) in endpoints.into_iter().zip(tangents).enumerate() {
        let Some(tangent) = tangent else { continue };
        let plane = dot(endpoint, tangent) - extension;
        if plane > 0.0 || plane <= best || cross(endpoint, tangent).abs() > radius {
            continue;
        }
        let projected = points.map(|point| offset(point, tangent, -plane));
        let other = 1 - index;
        let other_distance = cap_distance(projected[3 * other], tangents[other], radius, extension);
        if other_distance >= 0.0
            && interior_distance(
                projected,
                pieces,
                radius,
                0.0,
                constraints,
                min_handle,
                Some(index),
            ) >= 0.0
        {
            best = plane;
        }
    }
    best
}

fn monotone_line_distance(
    [start, first, second, end]: [Wide; 4],
    radius: f64,
    extension: f64,
    round: bool,
) -> Option<f64> {
    let chord = sub(end, start);
    let axis = unit(chord)?;
    let first = sub(first, start);
    let second = sub(second, start);
    if cross(chord, first) != 0.0 || cross(chord, second) != 0.0 {
        return None;
    }
    let length = dot(chord, chord);
    let a = dot(first, chord) / length;
    let b = dot(second, chord) / length;
    // The derivative is a quadratic with Bernstein weights a, b - a, 1 - b.
    // Nonnegative weights at the ends also admit a small negative middle weight.
    if a < 0.0 || b > 1.0 || (b - a) < -(a * (1.0 - b)).sqrt() {
        return None;
    }
    // Evaluate the segment directly, since quadratic reduction can invent a fold.
    let far = dot(start, axis).max(-dot(end, axis));
    let across = cross(start, axis).abs();
    if round {
        return Some(far.max(0.0).hypot(across) - radius);
    }
    let far = far - extension;
    let across = across - radius;
    Some(far.max(0.0).hypot(across.max(0.0)) + far.max(across).min(0.0))
}

fn interior_distance(
    points: [Wide; 4],
    pieces: u32,
    radius: f64,
    mut best: f64,
    constraints: [Option<Wide>; 2],
    min_handle: f64,
    cap_face: Option<usize>,
) -> f64 {
    let mut start = points[0];
    let mut incoming = 0.0;
    for piece in 0..pieces {
        let end = cubic_point(points, f64::from(piece + 1) / f64::from(pieces));
        let midpoint = cubic_point(points, (f64::from(piece) + 0.5) / f64::from(pieces));
        let mut control = sub(midpoint.map(|coord| coord * 2.0), lerp(start, end, 0.5));
        if piece == 0
            && let Some(tangent) = constraints[0]
        {
            control = offset(
                start,
                tangent,
                dot(sub(control, start), tangent).max(min_handle),
            );
        }
        if piece + 1 == pieces
            && let Some(tangent) = constraints[1]
        {
            control = offset(
                end,
                tangent,
                dot(sub(control, end), tangent).max(min_handle),
            );
        }
        // A subdivision point is an interior candidate only if both sides can minimize distance.
        if piece != 0 && incoming <= 0.0 && dot(start, sub(control, start)) >= 0.0 {
            best = best.min(start[0].hypot(start[1]) - radius);
        }
        let excluded_ends = [
            piece == 0 && cap_face == Some(0),
            piece + 1 == pieces && cap_face == Some(1),
        ];
        best = best.min(quadratic_interior_distance(start, control, end, excluded_ends) - radius);
        incoming = dot(end, sub(end, control));
        start = end;
    }
    best
}

fn quadratic_interior_distance(
    start: Wide,
    control: Wide,
    end: Wide,
    excluded_ends: [bool; 2],
) -> f64 {
    let linear = sub(control, start).map(|component| 2.0 * component);
    let quadratic = sub(sub(end, control), sub(control, start));
    let aa = 2.0 * dot(quadratic, quadratic);
    let bb = 3.0 * dot(quadratic, linear);
    let cc = dot(linear, linear) + 2.0 * dot(quadratic, start);
    let dd = dot(linear, start);
    let derivative = |fraction: f64| {
        if fraction == 1.0 {
            2.0 * dot(end, sub(end, control))
        } else {
            ((aa * fraction + bb) * fraction + cc) * fraction + dd
        }
    };
    let mut best = f64::INFINITY;
    let discriminant = bb * bb - 3.0 * aa * cc;
    let cuts = if aa > 0.0 && discriminant > 0.0 {
        let root = discriminant.sqrt();
        let stable = -bb - root.copysign(bb);
        let first = stable / (3.0 * aa);
        let second = cc / stable;
        [
            0.0,
            first.min(second).clamp(0.0, 1.0),
            first.max(second).clamp(0.0, 1.0),
            1.0,
        ]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    };
    for [mut low, mut high] in cuts.array_windows::<2>().copied() {
        // At a projected cap face, the terminal stationary point belongs to that face.
        // The degree reduction can perturb it into the adjacent monotonic interval.
        if low == high
            || (excluded_ends[0] && low == 0.0)
            || (excluded_ends[1] && high == 1.0)
            || derivative(low) >= 0.0
            || derivative(high) <= 0.0
        {
            continue;
        }
        for _ in 0..32 {
            let middle = (low + high) * 0.5;
            if derivative(middle) < 0.0 {
                low = middle;
            } else {
                high = middle;
            }
        }
        let fraction = (low + high) * 0.5;
        let point = offset(
            offset(start, linear, fraction),
            quadratic,
            fraction * fraction,
        );
        best = best.min(dot(point, point));
    }
    best.sqrt()
}

fn cap_distance(endpoint: Wide, tangent: Option<Wide>, radius: f64, extension: f64) -> f64 {
    let Some(tangent) = tangent else {
        return endpoint[0].hypot(endpoint[1]) - radius;
    };
    let outside = dot(endpoint, tangent);
    let across = cross(endpoint, tangent).abs() - radius;
    if outside < 0.0 {
        // The curve body owns the interior side, even when both endpoints are close.
        return (-outside).hypot(across.max(0.0));
    }
    let far = outside - extension;
    far.max(0.0).hypot(across.max(0.0)) + far.max(across).min(0.0)
}

fn join_distance(points: [Wide; 4]) -> f64 {
    let mut best = f64::INFINITY;
    let mut positive = true;
    let mut negative = true;
    for (start, end) in points.into_iter().zip(points.into_iter().cycle().skip(1)) {
        let edge = sub(end, start);
        let size = dot(edge, edge);
        if size != 0.0 {
            let nearest = offset(start, edge, (-dot(start, edge) / size).clamp(0.0, 1.0));
            best = best.min(dot(nearest, nearest));
        }
        let side = cross(start, end);
        positive &= side >= 0.0;
        negative &= side <= 0.0;
    }
    best.sqrt() * if positive || negative { -1.0 } else { 1.0 }
}

fn half_bits(value: f32) -> u16 {
    let bits = value.abs().min(65_504.0).to_bits();
    let sign = ((value.to_bits() >> 16) & 0x8000) as u16;
    let exponent = (bits >> 23) as i32 - 112;
    let mantissa = bits & 0x007f_ffff;
    if exponent < -10 {
        sign
    } else if exponent <= 0 {
        let shift = (14 - exponent) as u32;
        let fraction = mantissa | 0x0080_0000;
        sign | ((fraction + (1 << (shift - 1)) - 1 + ((fraction >> shift) & 1)) >> shift) as u16
    } else {
        sign | ((((exponent as u32) << 10) + ((mantissa + 0xfff + ((mantissa >> 13) & 1)) >> 13))
            as u16)
    }
}
