//! Inline quad materials for canvas strokes and grids. Append each shader to the
//! quad prelude and register its `vs_main` and `fs_main` with shader clipping,
//! triangle strips, batching and premultiplied alpha blending.

use fret_render::{Color, MaterialId, Rect};

mod dot_grid;
mod segment;

pub use crate::curve_sdf::{CURVE_SDF_SHADER_WGSL, SdfCurveInstance};
pub use dot_grid::{DOT_GRID_SHADER_WGSL, DotGridInstance};
pub use segment::{SEGMENT_SDF_SHADER_WGSL, SegmentCap, SegmentInstance};

/// Registration name for [`SEGMENT_SDF_SHADER_WGSL`].
pub const CANVAS_SEGMENT_MATERIAL: &str = "@fret_ui/canvas/segment-sdf";
/// Registration name for [`CURVE_SDF_SHADER_WGSL`].
pub const CANVAS_CURVE_MATERIAL: &str = "@fret_ui/canvas/curve-sdf";
/// Registration name for [`DOT_GRID_SHADER_WGSL`].
pub const CANVAS_DOT_GRID_MATERIAL: &str = "@fret_ui/canvas/dot-grid";

/// Canvas materials registered by the caller on the current renderer.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CanvasMaterials {
    /// Oriented segment shader, if available.
    pub segment: Option<MaterialId>,
    /// Analytic cubic shader, if available.
    pub curve: Option<MaterialId>,
    /// Procedural dot grid shader, if available.
    pub dot_grid: Option<MaterialId>,
}

impl CanvasMaterials {
    /// Sets the material for [`SegmentInstance`].
    #[must_use]
    pub const fn with_segment(mut self, material: MaterialId) -> Self {
        self.segment = Some(material);
        self
    }

    /// Sets the material for [`SdfCurveInstance`].
    #[must_use]
    pub const fn with_curve(mut self, material: MaterialId) -> Self {
        self.curve = Some(material);
        self
    }

    /// Sets the material for [`DotGridInstance`].
    #[must_use]
    pub const fn with_dot_grid(mut self, material: MaterialId) -> Self {
        self.dot_grid = Some(material);
        self
    }

    /// Returns whether all three registrations are absent.
    pub const fn is_empty(&self) -> bool {
        let Self {
            segment,
            curve,
            dot_grid,
        } = self;
        segment.is_none() && curve.is_none() && dot_grid.is_none()
    }
}

fn physical_scale(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.clamp(0.25, 8.0)
    } else {
        1.0
    }
}

fn valid_bounds(rect: Rect) -> bool {
    rect.width > 0.0
        && rect.height > 0.0
        && (rect.x + rect.width).is_finite()
        && (rect.y + rect.height).is_finite()
}

fn payload(first: [f32; 4], second: [f32; 4], a: Color, b: Color) -> [u8; 64] {
    let mut bytes = [0; 64];
    let words = [first, second, a.to_array(), b.to_array()]
        .into_iter()
        .flatten();
    for (dest, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *dest = word.to_le_bytes();
    }
    bytes
}

#[cfg(test)]
mod tests;
