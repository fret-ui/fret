use fret_render::{Color, DrawList, MaterialId, Rect};

use super::{payload, physical_scale, valid_bounds};

/// Oriented quad expansion and analytic segment coverage for [`SegmentInstance`].
pub const SEGMENT_SDF_SHADER_WGSL: &str = include_str!("segment_sdf.wgsl");

/// Coverage rule at one end of a segment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SegmentCap {
    /// Antialiased perpendicular cut.
    Butt,
    /// Semicircle centered on the endpoint.
    Round,
    /// Half-open bisector with slope `k` in the segment's tangent frame.
    /// The start owns the seam and the end excludes it. Use zero for a straight split.
    Miter(f32),
}

impl SegmentCap {
    /// Largest absolute slope supported by the miter extension.
    pub const MAX_MITER_K: f32 = 1.25;

    fn encode(self) -> Option<f32> {
        match self {
            Self::Butt => Some(0.0),
            Self::Round => Some(1.0),
            Self::Miter(k) if k.is_finite() => {
                Some(10.0 + k.clamp(-Self::MAX_MITER_K, Self::MAX_MITER_K))
            }
            Self::Miter(_) => None,
        }
    }
}

/// A surface-local segment with independent caps and straight linear endpoint colors.
/// Subpixel attenuation assumes uniform scaling matching `scale_factor`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct SegmentInstance {
    start: [f32; 2],
    end: [f32; 2],
    half_width: f32,
    scale: f32,
    start_mode: f32,
    end_mode: f32,
    start_color: Color,
    end_color: Color,
}

const _: () = assert!(size_of::<SegmentInstance>() == SegmentInstance::BYTE_SIZE);

impl SegmentInstance {
    /// Size of the four inline material vectors in bytes.
    pub const BYTE_SIZE: usize = 64;

    /// Creates a nondegenerate segment in logical pixels. The shader interpolates
    /// the colors in premultiplied linear space after clamping endpoint alpha.
    #[expect(
        clippy::too_many_arguments,
        reason = "explicit endpoint, cap and color pairs"
    )]
    pub fn new(
        start: [f32; 2],
        end: [f32; 2],
        width: f32,
        scale_factor: f32,
        start_cap: SegmentCap,
        end_cap: SegmentCap,
        mut start_color: Color,
        mut end_color: Color,
    ) -> Option<Self> {
        let dx = end[0] - start[0];
        let dy = end[1] - start[1];
        let length_squared = dx * dx + dy * dy;
        let half_width = width * 0.5;
        if !length_squared.is_finite()
            || length_squared <= 1e-8
            || !half_width.is_finite()
            || half_width <= 0.0
            || !start_color
                .to_array()
                .into_iter()
                .chain(end_color.to_array())
                .all(f32::is_finite)
        {
            return None;
        }
        start_color.a = start_color.a.clamp(0.0, 1.0);
        end_color.a = end_color.a.clamp(0.0, 1.0);
        let instance = Self {
            start,
            end,
            half_width,
            scale: physical_scale(scale_factor),
            start_mode: start_cap.encode()?,
            end_mode: end_cap.encode()?,
            start_color,
            end_color,
        };
        valid_bounds(instance.bounds()).then_some(instance)
    }

    /// Creates a segment with the same linear tint at both ends.
    pub fn solid(
        start: [f32; 2],
        end: [f32; 2],
        width: f32,
        scale_factor: f32,
        start_cap: SegmentCap,
        end_cap: SegmentCap,
        color: Color,
    ) -> Option<Self> {
        Self::new(
            start,
            end,
            width,
            scale_factor,
            start_cap,
            end_cap,
            color,
            color,
        )
    }

    fn effective_half_width(&self) -> f32 {
        self.half_width.max(0.5 / self.scale)
    }

    /// Conservative logical bounds including miter reach and the AA fringe.
    pub fn bounds(&self) -> Rect {
        let half_width = self.effective_half_width();
        let extra = |mode: f32| {
            if mode >= 1.5 {
                half_width * (mode - 10.0).abs()
            } else {
                0.0
            }
        };
        let pad = half_width + 1.0 / self.scale + extra(self.start_mode).max(extra(self.end_mode));
        let [ax, ay] = self.start;
        let [bx, by] = self.end;
        let x = ax.min(bx) - pad;
        let y = ay.min(by) - pad;
        Rect::new(x, y, ax.max(bx) + pad - x, ay.max(by) + pad - y)
    }

    /// Serializes endpoints, stroke parameters and colors as little-endian `f32`s.
    pub fn material_payload(&self) -> [u8; Self::BYTE_SIZE] {
        let [ax, ay] = self.start;
        let [bx, by] = self.end;
        payload(
            [ax, ay, bx, by],
            [self.half_width, self.scale, self.start_mode, self.end_mode],
            self.start_color,
            self.end_color,
        )
    }

    /// Appends a four-vertex material draw with a positive finite opacity multiplier.
    pub fn emit(&self, out: &mut DrawList, material: MaterialId, opacity: f32) -> bool {
        if !opacity.is_finite() || opacity <= 0.0 {
            return false;
        }
        out.try_push_material(
            self.bounds(),
            material,
            &self.material_payload(),
            opacity.min(1.0),
            4,
        )
        .is_ok()
    }

    /// Geometric distance at the original width in logical pixels. A half-open cut
    /// returns the shader's outside sentinel on the excluded side of the seam.
    pub fn signed_distance(&self, point: [f32; 2]) -> f32 {
        self.distance_at_width(point, self.half_width)
    }

    fn distance_at_width(&self, point: [f32; 2], half_width: f32) -> f32 {
        let dx = self.end[0] - self.start[0];
        let dy = self.end[1] - self.start[1];
        let length = |x: f32, y: f32| (x * x + y * y).sqrt();
        let len = length(dx, dy).max(1e-4);
        let (tx, ty) = (dx / len, dy / len);
        // Measure both caps from their own endpoints so a shared vertex has exact zero projection.
        let cap = |origin: [f32; 2], mode: f32, start: bool| {
            let x = point[0] - origin[0];
            let y = point[1] - origin[1];
            let proj = x * tx + y * ty;
            let axial = if start { -proj } else { proj };
            let side = -x * ty + y * tx;
            let line = side.abs() - half_width;
            if mode < 0.5 {
                length(axial.max(0.0), line.max(0.0)) + axial.max(line).min(0.0)
            } else if mode < 1.5 {
                length(axial.max(0.0), side) - half_width
            } else {
                let plane = proj + (mode - 10.0) * side;
                let outside = if start { plane < 0.0 } else { plane >= 0.0 };
                if outside { 1e4 } else { line }
            }
        };
        cap(self.start, self.start_mode, true).max(cap(self.end, self.end_mode, false))
    }

    /// Analytic coverage before clipping, tint and opacity. Strokes narrower than a
    /// physical pixel use a one-pixel footprint scaled by their physical width.
    pub fn coverage(&self, point: [f32; 2]) -> f32 {
        let attenuation = (2.0 * self.half_width * self.scale).clamp(0.0, 1.0);
        let distance = self.distance_at_width(point, self.effective_half_width());
        (0.5 - distance * self.scale).clamp(0.0, 1.0) * attenuation
    }
}
