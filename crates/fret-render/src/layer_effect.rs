use crate::{Color, ColorMatrix};

/// A shadow cast by the alpha contour of an isolated subtree.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct DropShadow {
    /// Logical displacement along X and Y.
    pub offset: [f32; 2],
    /// Gaussian standard deviation in logical pixels.
    pub blur: f32,
    /// Straight linear shadow color.
    pub color: Color,
}

impl DropShadow {
    /// Creates a shadow from logical lengths and a straight linear color.
    pub const fn new(offset: [f32; 2], blur: f32, color: Color) -> Self {
        Self {
            offset,
            blur,
            color,
        }
    }

    /// Removes non-finite inputs and clamps alpha and blur to their valid ranges.
    #[must_use]
    pub fn sanitized(self) -> Self {
        let [r, g, b, a] = self.color.to_array().map(finite);
        Self {
            offset: self.offset.map(finite_length),
            blur: finite_length(self.blur).max(0.0),
            color: Color::from_linear(r.max(0.0), g.max(0.0), b.max(0.0), a.clamp(0.0, 1.0)),
        }
    }

    /// Conservative logical expansion around the caster.
    pub fn outer_outset(self) -> f32 {
        if self.color.a > 0.0 {
            3.0 * self.blur + self.offset[0].abs().max(self.offset[1].abs())
        } else {
            0.0
        }
    }
}

/// Filters applied to an isolated subtree before its final blend and opacity.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct LayerEffect {
    /// Linear straight-color filter applied after spatial filters.
    pub color_matrix: Option<ColorMatrix>,
    /// Foreground Gaussian standard deviation in logical pixels.
    pub blur: f32,
    /// Shadow cast by the filtered foreground and composited underneath it.
    pub drop_shadow: Option<DropShadow>,
}

impl LayerEffect {
    /// Sets the optional final color filter.
    #[must_use]
    pub const fn with_color_matrix(mut self, matrix: ColorMatrix) -> Self {
        self.color_matrix = Some(matrix);
        self
    }

    /// Sets the foreground blur in logical pixels.
    #[must_use]
    pub const fn with_blur(mut self, blur: f32) -> Self {
        self.blur = blur;
        self
    }

    /// Sets the shadow cast by the foreground.
    #[must_use]
    pub const fn with_drop_shadow(mut self, shadow: DropShadow) -> Self {
        self.drop_shadow = Some(shadow);
        self
    }

    /// Returns whether there is no filter to apply.
    pub fn is_identity(&self) -> bool {
        self.color_matrix.is_none() && self.blur == 0.0 && self.drop_shadow.is_none()
    }

    /// Removes invalid or ineffective components before recording or rendering the effect.
    #[must_use]
    pub fn sanitized(self) -> Self {
        Self {
            color_matrix: self.color_matrix.filter(|matrix| {
                *matrix != ColorMatrix::IDENTITY
                    && matrix.rows.iter().flatten().all(|value| value.is_finite())
            }),
            blur: finite_length(self.blur).max(0.0),
            drop_shadow: self
                .drop_shadow
                .map(DropShadow::sanitized)
                .filter(|shadow| shadow.color.a > 0.0),
        }
    }

    /// Returns whether the effect samples neighboring pixels.
    pub fn is_spatial(&self) -> bool {
        self.blur > 0.0 || self.drop_shadow.is_some_and(|shadow| shadow.color.a > 0.0)
    }

    /// Conservative logical expansion of the combined spatial filters.
    pub fn outer_outset(&self) -> f32 {
        3.0 * self.blur + self.drop_shadow.map_or(0.0, DropShadow::outer_outset)
    }

    /// Inverts the filter footprint to bound the source needed for an output clip.
    #[doc(hidden)]
    pub fn required_source(&self, [min, max]: [[f32; 2]; 2], scale: f32) -> [[f32; 2]; 2] {
        let support = |blur| {
            LayerBlur::new(blur, scale).map_or(0.0, |plan| {
                ((plan.sigma() * 3.0).ceil() + 2.0) * plan.stride() as f32 / scale
            })
        };
        let foreground = support(self.blur);
        let mut before = [foreground; 2];
        let mut after = before;
        if let Some(shadow) = self.drop_shadow.filter(|shadow| shadow.color.a > 0.0) {
            let pad = foreground + support(shadow.blur) + scale.recip();
            for axis in 0..2 {
                before[axis] = before[axis].max(pad + shadow.offset[axis]);
                after[axis] = after[axis].max(pad - shadow.offset[axis]);
            }
        }
        [
            std::array::from_fn(|i| min[i] - before[i]),
            std::array::from_fn(|i| max[i] + after[i]),
        ]
    }
}

/// Outsets logical edges and rounds them outwards on the signed surface pixel grid.
#[doc(hidden)]
pub fn layer_pixel_bounds(
    [min, max]: [[f32; 2]; 2],
    outset: f32,
    scale: f32,
) -> Option<[[i64; 2]; 2]> {
    if !(0..2).all(|i| min[i].is_finite() && max[i].is_finite() && min[i] < max[i]) {
        return None;
    }
    let scale = f64::from(scale);
    Some([
        min.map(|edge| (f64::from(edge - outset) * scale).floor() as i64),
        max.map(|edge| (f64::from(edge + outset) * scale).ceil() as i64),
    ])
}

fn finite(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

fn finite_length(value: f32) -> f32 {
    if (16.0 * value).is_finite() {
        value
    } else {
        0.0
    }
}

/// Physical sampling plan for a foreground or contour Gaussian blur.
#[derive(Debug, Clone, Copy)]
pub struct LayerBlur {
    sigma: f32,
    reductions: u32,
}

impl LayerBlur {
    /// Resolves the logical standard deviation at the attachment scale.
    pub fn new(blur: f32, scale: f32) -> Option<Self> {
        if blur <= 0.0 || !blur.is_finite() {
            return None;
        }
        let mut sigma = (blur * scale).clamp(0.01, 256.0);
        let mut reductions = 0;
        while sigma > 4.0 {
            sigma *= 0.5;
            reductions += 1;
        }
        Some(Self { sigma, reductions })
    }

    /// Standard deviation after downsampling.
    pub fn sigma(self) -> f32 {
        self.sigma
    }

    /// Number of half-resolution passes before the separable Gaussian.
    pub fn reductions(self) -> u32 {
        self.reductions
    }

    /// Ratio of original to downsampled pixels.
    pub fn stride(self) -> u32 {
        1 << self.reductions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_sanitize_lengths_and_accumulate_visible_outsets() {
        let shadow = DropShadow::new([-5.0, 2.0], 3.0, Color::BLACK);
        assert_eq!(shadow.outer_outset(), 14.0);
        let effect = LayerEffect::default()
            .with_blur(2.0)
            .with_drop_shadow(shadow);
        assert_eq!(effect.sanitized(), effect);
        assert_eq!(effect.outer_outset(), 20.0);
        assert!(!effect.is_identity());
        assert!(LayerEffect::default().is_identity());
        assert!(
            LayerEffect::default()
                .with_blur(f32::NAN)
                .with_drop_shadow(DropShadow::new([32.0; 2], 4.0, Color::TRANSPARENT))
                .with_color_matrix(ColorMatrix::IDENTITY)
                .sanitized()
                .is_identity()
        );

        let invalid = DropShadow::new(
            [f32::MAX, f32::NEG_INFINITY],
            -5.0,
            Color::from_linear(f32::INFINITY, -1.0, 1.5, 2.0),
        );
        assert_eq!(
            invalid.sanitized(),
            DropShadow::new([0.0; 2], 0.0, Color::from_linear(0.0, 0.0, 1.5, 1.0))
        );
    }
}
