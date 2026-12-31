use fret_render::{Color, DrawList, MaterialId, Rect};

use super::{payload, physical_scale, valid_bounds};

/// Procedural dot grid with a major intersection every four cells on both axes.
pub const DOT_GRID_SHADER_WGSL: &str = include_str!("dot_grid.wgsl");

/// A single viewport quad. Its rectangle travels separately in the draw command.
///
/// The shader preserves center precision across large grids by accumulating the
/// fractional and integer steps with nested fused multiply-adds. At exact `.5`
/// physical-pixel rounding ties (for example, spacing 24, zoom 1.06, pan -61 and
/// DPR 2), quantizing the local origin to `f32` can move the snapped position by
/// at most one physical pixel relative to `f64` CPU ticks. The quad clips dots
/// at the half-open right and bottom edges of the viewport.
/// Use `dot_size < step_px - 1.0 / scale_factor` to avoid clipping at adjacent cells.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DotGridInstance {
    bounds: Rect,
    params: GridParams,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
struct GridParams {
    origin: [f32; 2],
    step_int: f32,
    dot_size: f32,
    phase: [f32; 2],
    scale: f32,
    step_frac: f32,
    minor: Color,
    major: Color,
}

const _: () = assert!(size_of::<GridParams>() == DotGridInstance::BYTE_SIZE);

impl DotGridInstance {
    /// Inline payload size in bytes, excluding the quad bounds.
    pub const BYTE_SIZE: usize = 64;

    /// Creates a grid in logical pixels. `origin` is a dot center relative to
    /// `bounds`. `phase` gives its column and row indices modulo four.
    #[expect(
        clippy::too_many_arguments,
        reason = "explicit grid placement, snapping and two ink colors"
    )]
    pub fn new(
        bounds: Rect,
        origin: [f32; 2],
        step_px: f64,
        phase: [f32; 2],
        dot_size: f32,
        scale_factor: f32,
        minor_color: Color,
        major_color: Color,
    ) -> Option<Self> {
        if !valid_bounds(bounds)
            || !step_px.is_finite()
            || step_px < 1.0
            || step_px > f64::from(f32::MAX)
            || !dot_size.is_finite()
            || dot_size <= 0.0
            || !origin
                .into_iter()
                .chain(phase)
                .chain(minor_color.to_array())
                .chain(major_color.to_array())
                .all(f32::is_finite)
        {
            return None;
        }
        let step_int = step_px.trunc() as f32;
        let step_frac = (step_px - f64::from(step_int)) as f32;
        Some(Self {
            bounds,
            params: GridParams {
                origin,
                step_int,
                dot_size,
                phase,
                scale: physical_scale(scale_factor),
                step_frac,
                minor: minor_color,
                major: major_color,
            },
        })
    }

    /// Returns the surface-local viewport of the quad.
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Serializes the grid parameters and both straight linear colors in little-endian order.
    pub fn material_payload(&self) -> [u8; Self::BYTE_SIZE] {
        let GridParams {
            origin: [x, y],
            step_int,
            dot_size,
            phase: [px, py],
            scale,
            step_frac,
            minor,
            major,
        } = self.params;
        payload(
            [x, y, step_int, dot_size],
            [px, py, scale, step_frac],
            minor,
            major,
        )
    }

    /// Appends one viewport quad with a positive finite opacity multiplier.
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

    /// Returns coverage and major-dot selection relative to the viewport's top left.
    /// Points outside the quad return `(0.0, false)`.
    pub fn sample_local(&self, local_point: [f32; 2]) -> (f32, bool) {
        if !(0.0..self.bounds.width).contains(&local_point[0])
            || !(0.0..self.bounds.height).contains(&local_point[1])
        {
            return (0.0, false);
        }
        // Match the shader's f32 addition before floor, even one ULP below a tie.
        let round_half_away = |v: f32| (v.abs() + 0.5).floor().copysign(v);
        let p = &self.params;
        let half = p.dot_size * 0.5;
        let step = p.step_int + p.step_frac;
        let [(dx, major_x), (dy, major_y)] = [0, 1].map(|axis| {
            let pos = local_point[axis];
            let origin = p.origin[axis];
            let cell = round_half_away((pos - origin) / step);
            let raw = cell.mul_add(p.step_int, cell.mul_add(p.step_frac, origin));
            let center = round_half_away((raw - half) * p.scale) / p.scale + half;
            let index = cell + p.phase[axis];
            (
                pos - center,
                (index - 4.0 * (index * 0.25).round()).abs() < 0.25,
            )
        });
        let dist = (dx * dx + dy * dy).sqrt();
        (
            (0.5 + (half - dist) * p.scale).clamp(0.0, 1.0),
            major_x && major_y,
        )
    }
}
