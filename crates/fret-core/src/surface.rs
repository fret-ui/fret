//! Coordinate mapping for a presented screen surface.

use fret_render::{Rect, SurfaceMapping};

use crate::layout::Edges;

/// Chooses the logical canvas and its uniform scale inside a physical attachment.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum UiScalePolicy {
    /// Uses the host's DPI scale, then applies the requested zoom.
    #[default]
    NativeDpi,
    /// Fill the attachment. `match_height` interpolates between the width and height
    /// scale ratios in log space (`0` matches width, `1` matches height).
    MatchReference {
        /// Reference design width and height in logical pixels.
        reference: [f32; 2],
        /// Balance between the width and height scale ratios, clamped to `[0, 1]`.
        match_height: f32,
    },
    /// Present a fixed logical extent, centered with letterboxing when needed.
    ContainAspect {
        /// Logical canvas width and height before zoom and mapping.
        reference: [f32; 2],
    },
}

/// Pixel quantization applied after a surface's scale and zoom are resolved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UiScaleSnap {
    /// Allows fractional physical pixels per logical pixel.
    #[default]
    Continuous,
    /// Quantize to whole physical pixels per logical pixel when the scale is at least one.
    Integer,
}

impl UiScalePolicy {
    /// `safe_insets` are measured in physical pixels from the attachment edges.
    pub fn resolve(
        self,
        attachment: [f32; 2],
        dpi: f32,
        zoom: f32,
        snap: UiScaleSnap,
        safe_insets: Edges<f32>,
    ) -> SurfaceMapping {
        let attachment = attachment.map(extent);
        let dpi = scale_or_one(dpi);
        let zoom = scale_or_one(zoom);
        let ratio = |reference: [f32; 2]| {
            let [width, height] = reference.map(scale_or_one);
            [attachment[0] / width, attachment[1] / height]
        };
        let (base_scale, contain) = match self {
            Self::NativeDpi => (dpi, false),
            Self::MatchReference {
                reference,
                match_height,
            } => {
                let [x, y] = ratio(reference).map(scale_or_one);
                let t = if match_height.is_finite() {
                    match_height.clamp(0.0, 1.0)
                } else {
                    0.5
                };
                ((x.ln() * (1.0 - t) + y.ln() * t).exp(), false)
            }
            Self::ContainAspect { reference } => {
                let [x, y] = ratio(reference);
                (x.min(y), true)
            }
        };
        let mut scale = scale_or_one(base_scale * zoom);
        if contain && base_scale > 0.0 {
            scale = scale.min(base_scale);
        }
        if snap == UiScaleSnap::Integer && scale >= 1.0 {
            scale = if contain {
                scale.floor()
            } else {
                scale.round()
            };
        }
        let [outer_w, outer_h] = attachment;
        let [width, height] = match self {
            Self::ContainAspect { reference } if outer_w > 0.0 && outer_h > 0.0 => {
                let [width, height] = reference.map(scale_or_one);
                [(width * scale).min(outer_w), (height * scale).min(outer_h)]
            }
            _ => attachment,
        };
        let center = |bar_space: f32| (bar_space * 0.5).round().min(bar_space.floor());
        let x = center(outer_w - width);
        let y = center(outer_h - height);
        SurfaceMapping::new(
            attachment,
            Rect::new(x, y, width, height),
            dpi,
            scale,
            [
                safe_insets.left,
                safe_insets.right,
                safe_insets.top,
                safe_insets.bottom,
            ],
        )
    }
}

fn extent(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn scale_or_one(value: f32) -> f32 {
    if value.is_finite() && value > f32::MIN_POSITIVE && value.recip().is_finite() {
        value
    } else {
        1.0
    }
}
