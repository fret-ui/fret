//! Backend-neutral decorations for an SDF quad.

use smallvec::SmallVec;

use crate::{BorderColors, Color, PixelSnap};

/// Maximum number of shadows painted for one quad.
pub const MAX_BOX_SHADOWS: usize = 8;
/// Maximum number of stops sampled for one gradient.
pub const MAX_GRADIENT_STOPS: usize = 8;

/// How an isolated group combines its premultiplied output with the destination.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlendMode {
    /// Composites the source over the destination using source alpha.
    #[default]
    SrcOver,
    /// Multiplies overlapping colors, preserving the contributions outside the overlap.
    Multiply,
    /// Combines the colors using the complements of their channel values.
    Screen,
    /// Adds the premultiplied source and destination RGB channels.
    Additive,
    /// Takes the lower premultiplied RGB value on each channel.
    Darken,
    /// Takes the higher premultiplied RGB value on each channel.
    Lighten,
    /// Subtracts source RGB from destination RGB and preserves destination alpha.
    Subtract,
    /// Keeps the destination scaled by the source alpha.
    DstIn,
    /// Keeps the destination scaled by one minus the source alpha.
    DstOut,
    /// Keeps the source scaled by the destination alpha.
    SrcIn,
    /// Composites the absolute difference of the overlapping straight colors.
    Difference,
    /// Composites the exclusion of the overlapping colors.
    Exclusion,
}

impl BlendMode {
    /// Whether a transparent source can remove destination pixels inside the clip.
    pub const fn clears_without_source(self) -> bool {
        matches!(self, Self::DstIn | Self::SrcIn)
    }

    /// Whether compositing requires a snapshot of the destination.
    pub const fn reads_destination(self) -> bool {
        matches!(self, Self::SrcIn | Self::Difference | Self::Exclusion)
    }

    /// Whether this mode applies the ancestor clip when the isolated source is composited.
    pub const fn clips_layer_composite(self) -> bool {
        matches!(
            self,
            Self::DstIn | Self::DstOut | Self::SrcIn | Self::Difference | Self::Exclusion
        )
    }

    /// Whether this mode modifies only the destination and adds no source color.
    pub const fn is_destination_mask(self) -> bool {
        matches!(self, Self::DstIn | Self::DstOut)
    }
}

/// Whether a node paints into an isolated group independent of its surroundings.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    /// Lets the renderer determine whether the group's effects require isolation.
    #[default]
    Auto,
    /// Forces the subtree to paint as a separate group.
    Isolate,
}

/// Pattern painted within the quad's border area.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BorderStyle {
    /// Paint a continuous border.
    #[default]
    Solid,
    /// Repeat dashes along the perimeter of the quad.
    Dashed,
}

/// Box used to clip a quad's background fill.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BackgroundClip {
    /// Extends the fill under the border to the outer contour.
    #[default]
    BorderBox,
    /// Constrains the fill to the inner contour of the painted border.
    PaddingBox,
}

/// Shadow cast by a quad or painted inside it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BoxShadow {
    pub(crate) offset: [f32; 2],
    pub(crate) blur: f32,
    pub(crate) spread: f32,
    pub(crate) color: Color,
    pub(crate) inset: bool,
}

impl BoxShadow {
    /// Borrows the shadow offset for an in-place style update.
    pub fn offset_mut(&mut self) -> &mut [f32; 2] {
        &mut self.offset
    }

    /// Borrows the shadow blur for an in-place style update.
    pub fn blur_mut(&mut self) -> &mut f32 {
        &mut self.blur
    }

    /// Borrows the shadow spread for an in-place style update.
    pub fn spread_mut(&mut self) -> &mut f32 {
        &mut self.spread
    }

    /// Borrows the shadow color for an in-place style update.
    pub fn color_mut(&mut self) -> &mut Color {
        &mut self.color
    }

    /// Describes a shadow in logical pixels with a straight linear color.
    pub const fn new(offset: [f32; 2], blur: f32, spread: f32, color: Color, inset: bool) -> Self {
        Self {
            offset,
            blur,
            spread,
            color,
            inset,
        }
    }

    /// Logical displacement `[x, y]` of the shadow.
    pub const fn offset(&self) -> [f32; 2] {
        self.offset
    }

    /// Sets the logical displacement.
    #[must_use]
    pub const fn with_offset(mut self, offset: [f32; 2]) -> Self {
        self.offset = offset;
        self
    }

    /// Non-negative Gaussian blur radius in logical pixels. `0.0` produces a crisp shadow or bevel.
    pub const fn blur(&self) -> f32 {
        self.blur
    }

    /// Sets the blur radius in logical pixels.
    #[must_use]
    pub const fn with_blur(mut self, blur: f32) -> Self {
        self.blur = blur;
        self
    }

    /// Signed expansion of the shadow shape in logical pixels.
    pub const fn spread(&self) -> f32 {
        self.spread
    }

    /// Sets the signed expansion in logical pixels.
    #[must_use]
    pub const fn with_spread(mut self, spread: f32) -> Self {
        self.spread = spread;
        self
    }

    /// Straight linear shadow color.
    pub const fn color(&self) -> Color {
        self.color
    }

    /// Sets the shadow color.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    /// Whether the shadow paints inside the quad's padding contour.
    pub const fn inset(&self) -> bool {
        self.inset
    }

    /// Sets whether the shadow paints inside the padding contour.
    #[must_use]
    pub const fn with_inset(mut self, inset: bool) -> Self {
        self.inset = inset;
        self
    }

    /// Resolves a shadow's physical contour before paint. Hard inset strokes
    /// share the border's width rule and keep both edges on the pixel grid.
    pub fn resolve(self, snap: Option<PixelSnap>) -> ResolvedShadow {
        let shadow = self.sanitized();
        let (spread, offset) = snap
            .filter(|_| {
                shadow.inset
                    && shadow.blur == 0.0
                    && (shadow.spread != 0.0 || shadow.offset != [0.0; 2])
            })
            .map(|snap| {
                if shadow.spread != 0.0 {
                    snap.hard_inset(shadow.spread, shadow.offset)
                } else {
                    let snapped = snap
                        .border(crate::BorderWidths([
                            shadow.offset[0].abs(),
                            0.0,
                            shadow.offset[1].abs(),
                            0.0,
                        ]))
                        .0;
                    let offset = [
                        if shadow.offset[0] == 0.0 {
                            0.0
                        } else {
                            snapped[0].copysign(shadow.offset[0])
                        },
                        if shadow.offset[1] == 0.0 {
                            0.0
                        } else {
                            snapped[2].copysign(shadow.offset[1])
                        },
                    ];
                    ([0.0; 2], offset)
                }
            })
            .filter(|(spread, offset)| spread.iter().chain(offset).all(|v| (12.0 * v).is_finite()))
            .unwrap_or(([shadow.spread; 2], shadow.offset));
        ResolvedShadow {
            offset,
            blur: shadow.blur,
            spread,
            color: shadow.color,
            inset: shadow.inset,
        }
    }

    /// Sanitizes lengths before expanding or uploading the caster geometry.
    pub fn sanitized(self) -> Self {
        let finite = |value: f32| {
            if (12.0 * value).is_finite() {
                value
            } else {
                0.0
            }
        };
        Self {
            offset: self.offset.map(finite),
            blur: finite(self.blur).max(0.0) + 0.0,
            spread: finite(self.spread),
            ..self
        }
    }

    /// Conservative symmetric paint margin, excluding rasterization coverage.
    pub fn outer_outset(self) -> f32 {
        if self.inset || self.color.a.is_nan() || self.color.a <= 0.0 {
            return 0.0;
        }
        let shadow = self.sanitized();
        3.0 * shadow.blur
            + shadow.spread.max(0.0)
            + shadow.offset[0].abs().max(shadow.offset[1].abs())
    }
}

/// Shadow parameters after resolving the contour against the pixel grid.
#[derive(Debug, Clone, Copy, Default)]
pub struct ResolvedShadow {
    pub(crate) offset: [f32; 2],
    pub(crate) blur: f32,
    pub(crate) spread: [f32; 2],
    pub(crate) color: Color,
    pub(crate) inset: bool,
}

impl ResolvedShadow {
    /// Resolved logical displacement along X and Y.
    pub const fn offset(&self) -> [f32; 2] {
        self.offset
    }

    /// Gaussian blur radius in logical pixels.
    pub const fn blur(&self) -> f32 {
        self.blur
    }

    /// Resolved signed expansion in logical pixels along X and Y.
    pub const fn spread(&self) -> [f32; 2] {
        self.spread
    }

    /// Straight linear shadow color.
    pub const fn color(&self) -> Color {
        self.color
    }

    /// Whether the shadow paints inside the padding contour.
    pub const fn inset(&self) -> bool {
        self.inset
    }
}

/// Color space used to interpolate between gradient stops.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum GradientColorSpace {
    /// Interpolates linear RGB channels.
    #[default]
    Linear,
    /// Interpolates sRGB-encoded RGB channels.
    Srgb,
    /// Interpolates in the perceptual Oklab color space.
    Oklab,
    /// Interpolates in polar Oklch (perceptual lightness, chroma, and shortest-arc hue).
    Oklch,
}

/// Procedural fill pattern evaluated analytically inside an SDF quad without ABI growth.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum QuadPattern {
    /// Standard solid or gradient fill.
    #[default]
    Solid,
    /// Procedural anti-aliased sine-wave underline inside the quad bounds.
    WavyUnderline {
        /// Horizontal wavelength (period) in logical pixels. Non-positive values default to `6.0`.
        wavelength: f32,
        /// Stroke thickness in logical pixels. Non-positive values default to `1.2`.
        thickness: f32,
    },
    /// Procedural anti-aliased circular-dot underline inside the quad bounds.
    DottedUnderline {
        /// Center-to-center dot period in logical pixels. Non-positive values default to `4.0`.
        period: f32,
        /// Dot diameter in logical pixels. Non-positive values default to `1.5`.
        thickness: f32,
    },
    /// Procedural anti-aliased horizontal dashed underline inside the quad bounds.
    DashedUnderline {
        /// Dash-plus-gap repeat period in logical pixels. Non-positive values default to `6.0`.
        period: f32,
        /// Stroke thickness in logical pixels. Non-positive values default to `1.2`.
        thickness: f32,
    },
}

impl QuadPattern {
    /// Default wavelength in logical pixels for [`Self::WavyUnderline`].
    pub const DEFAULT_WAVY_WAVELENGTH: f32 = 6.0;
    /// Default stroke thickness in logical pixels for [`Self::WavyUnderline`].
    pub const DEFAULT_WAVY_THICKNESS: f32 = 1.2;
    /// Default center-to-center period in logical pixels for [`Self::DottedUnderline`].
    pub const DEFAULT_DOTTED_PERIOD: f32 = 4.0;
    /// Default dot diameter in logical pixels for [`Self::DottedUnderline`].
    pub const DEFAULT_DOTTED_THICKNESS: f32 = 1.5;
    /// Default repeat period in logical pixels for [`Self::DashedUnderline`].
    pub const DEFAULT_DASHED_PERIOD: f32 = 6.0;
    /// Default stroke thickness in logical pixels for [`Self::DashedUnderline`].
    pub const DEFAULT_DASHED_THICKNESS: f32 = 1.2;

    /// Returns whether this pattern is the default solid fill.
    #[inline]
    #[must_use]
    pub const fn is_solid(self) -> bool {
        matches!(self, Self::Solid)
    }

    /// Returns the 2-bit pattern code packed into `QuadInstance::effects[1]` bits `4..=5`.
    #[inline]
    #[must_use]
    pub const fn pattern_id(self) -> u32 {
        match self {
            Self::Solid => 0,
            Self::WavyUnderline { .. } => 1,
            Self::DottedUnderline { .. } => 2,
            Self::DashedUnderline { .. } => 3,
        }
    }

    /// Returns sanitized `(period, thickness)` parameters in logical pixels.
    #[must_use]
    pub fn resolved_params(self) -> (f32, f32) {
        let positive = |v: f32, default: f32| {
            if v.is_finite() && v > 0.0 { v } else { default }
        };
        match self {
            Self::Solid => (0.0, 0.0),
            Self::WavyUnderline {
                wavelength,
                thickness,
            } => (
                positive(wavelength, Self::DEFAULT_WAVY_WAVELENGTH).clamp(0.5, 255.0),
                positive(thickness, Self::DEFAULT_WAVY_THICKNESS).clamp(0.25, 255.0),
            ),
            Self::DottedUnderline { period, thickness } => (
                positive(period, Self::DEFAULT_DOTTED_PERIOD).clamp(0.5, 255.0),
                positive(thickness, Self::DEFAULT_DOTTED_THICKNESS).clamp(0.25, 255.0),
            ),
            Self::DashedUnderline { period, thickness } => (
                positive(period, Self::DEFAULT_DASHED_PERIOD).clamp(0.5, 255.0),
                positive(thickness, Self::DEFAULT_DASHED_THICKNESS).clamp(0.25, 255.0),
            ),
        }
    }

    /// Packs `(period, thickness)` into a Q8.8 `u32` word for `QuadInstance::effects[0]`.
    #[must_use]
    pub fn pack_params(self) -> u32 {
        if self.is_solid() {
            return 0;
        }
        let (period, thickness) = self.resolved_params();
        let period_q8 = (period * 256.0).round().clamp(128.0, 65535.0) as u32;
        let thickness_q8 = (thickness * 256.0).round().clamp(64.0, 65535.0) as u32;
        (period_q8 & 0xffff) | ((thickness_q8 & 0xffff) << 16)
    }

    /// Decodes a Q8.8 word produced by [`Self::pack_params`] back to `(period, thickness)`.
    #[inline]
    #[must_use]
    pub fn unpack_params(packed: u32) -> (f32, f32) {
        let period = (packed & 0xffff) as f32 * (1.0 / 256.0);
        let thickness = (packed >> 16) as f32 * (1.0 / 256.0);
        (period, thickness)
    }
}

/// A color at one position along a gradient.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    /// Straight linear color at the stop.
    pub color: Color,
    /// Position along the gradient, normally in `0.0..=1.0`.
    pub offset: f32,
}

/// An authored gradient with owned stops.
pub type Gradient = GradientData<SmallVec<[GradientStop; 4]>>;

/// A gradient borrowing the frame's contiguous stop storage.
pub type GradientView<'a> = GradientData<&'a [GradientStop]>;

impl Gradient {
    /// Borrows the geometry and stops of this gradient for frame extraction.
    pub fn as_view(&self) -> GradientView<'_> {
        self.map_stops(SmallVec::as_slice)
    }

    /// Replaces the geometry and stops while retaining the allocated stop capacity.
    pub fn replace_from(&mut self, source: GradientView<'_>) {
        let mut storage = std::mem::take(match self {
            Self::Linear { stops, .. } | Self::Radial { stops, .. } | Self::Conic { stops, .. } => {
                stops
            }
        });
        storage.clear();
        *self = source.map_stops(|stops| {
            storage.extend_from_slice(stops);
            storage
        });
    }
}

impl From<GradientView<'_>> for Gradient {
    fn from(view: GradientView<'_>) -> Self {
        view.map_stops(|stops| stops.iter().copied().collect())
    }
}

/// Gradient geometry parameterized by its owned or borrowed stop storage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GradientData<Stops> {
    /// A ramp along an axis across the quad.
    Linear {
        /// Angle in radians, measured from positive X towards positive Y.
        angle: f32,
        /// Colors and positions along the ramp.
        stops: Stops,
        /// Interpolation space for the stop colors.
        color_space: GradientColorSpace,
    },
    /// An elliptical ramp measured outward from a center.
    Radial {
        /// Center in normalized quad coordinates.
        center: [f32; 2],
        /// Radii along X and Y in normalized quad coordinates.
        radius: [f32; 2],
        /// Colors and positions along the ramp.
        stops: Stops,
        /// Interpolation space for the stop colors.
        color_space: GradientColorSpace,
    },
    /// An angular ramp that makes one turn around a center.
    Conic {
        /// Center in normalized quad coordinates.
        center: [f32; 2],
        /// Start angle in radians, measured from positive X towards positive Y.
        start_angle: f32,
        /// Colors and positions around the turn.
        stops: Stops,
        /// Interpolation space for the stop colors.
        color_space: GradientColorSpace,
    },
}

impl<Stops: AsRef<[GradientStop]>> GradientData<Stops> {
    /// Borrows the gradient's stops in their stored order.
    pub fn stops(&self) -> &[GradientStop] {
        match self {
            Self::Linear { stops, .. } | Self::Radial { stops, .. } | Self::Conic { stops, .. } => {
                stops.as_ref()
            }
        }
    }
}

impl<Stops> GradientData<Stops> {
    /// Returns the color space used for interpolation.
    pub fn color_space(&self) -> GradientColorSpace {
        match *self {
            Self::Linear { color_space, .. }
            | Self::Radial { color_space, .. }
            | Self::Conic { color_space, .. } => color_space,
        }
    }

    pub(crate) fn map_stops<'a, Mapped>(
        &'a self,
        map: impl FnOnce(&'a Stops) -> Mapped,
    ) -> GradientData<Mapped> {
        match *self {
            Self::Linear {
                angle,
                ref stops,
                color_space,
            } => GradientData::Linear {
                angle,
                stops: map(stops),
                color_space,
            },
            Self::Radial {
                center,
                radius,
                ref stops,
                color_space,
            } => GradientData::Radial {
                center,
                radius,
                stops: map(stops),
                color_space,
            },
            Self::Conic {
                center,
                start_angle,
                ref stops,
                color_space,
            } => GradientData::Conic {
                center,
                start_angle,
                stops: map(stops),
                color_space,
            },
        }
    }
}

/// Additional paint on a single quad. Colors include their own alpha before subtree opacity.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct QuadDecoration {
    /// Width of the outer ring in logical pixels. A visible quad's ring is clipped to the surface.
    pub ring_width: f32,
    /// Signed gap from the border in logical pixels. Negative offsets inset the ring.
    pub ring_offset: f32,
    /// Straight linear color of the outer ring.
    pub ring_color: Color,
    /// Shadows in paint order. Only the first [`MAX_BOX_SHADOWS`] are rendered.
    pub shadows: SmallVec<[BoxShadow; 4]>,
    /// Replaces the solid fill when present.
    pub gradient: Option<Gradient>,
    /// Replaces solid border colors when present.
    pub border_gradient: Option<Box<Gradient>>,
    /// Pattern filling the border area.
    pub border_style: BorderStyle,
    /// Optional colors for the physical sides of the border.
    pub border_colors: Option<BorderColors>,
    /// Clip for the background fill or gradient.
    pub background_clip: BackgroundClip,
}

/// Additional quad paint borrowing flat frame-local storage.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct QuadDecorationView<'a> {
    /// Outer ring width in logical pixels.
    pub ring_width: f32,
    /// Signed gap from the border in logical pixels. Negative offsets inset the ring.
    pub ring_offset: f32,
    /// Straight linear color of the outer ring.
    pub ring_color: Color,
    /// Shadows in paint order. Only the first [`MAX_BOX_SHADOWS`] are rendered.
    pub shadows: &'a [BoxShadow],
    /// Optional gradient replacing the solid fill.
    pub gradient: Option<GradientView<'a>>,
    /// Optional gradient replacing the solid border colors.
    pub border_gradient: Option<GradientView<'a>>,
    /// Pattern filling the border area.
    pub border_style: BorderStyle,
    /// Optional colors for the physical sides of the border.
    pub border_colors: Option<BorderColors>,
    /// Clip for the background fill or gradient.
    pub background_clip: BackgroundClip,
}

impl QuadDecorationView<'_> {
    /// Configures the borrowed decoration before adding it to a draw list.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Returns the width and signed offset after snapping both edges at uniform density.
    /// A visible ring always covers at least one device pixel when snapped.
    #[must_use]
    pub fn ring_geometry(self, snap: Option<crate::PixelSnap>) -> (f32, f32) {
        let finite = |v: f32| if (12.0 * v).is_finite() { v } else { 0.0 };
        let width = finite(self.ring_width).max(0.0);
        let offset = finite(self.ring_offset);
        if width > 0.0
            && let Some([x, y]) = snap.map(crate::PixelSnap::density)
            && x == y
            && x.is_finite()
            && x > 0.0
        {
            let scale = f64::from(x);
            let inner = (f64::from(offset) * scale).round();
            let outer = ((f64::from(offset) + f64::from(width)) * scale).round();
            let snapped = ((outer - inner).max(1.0) / scale) as f32;
            let gap = (inner / scale) as f32;
            if finite(snapped) > 0.0 && (12.0 * gap).is_finite() {
                return (snapped, gap);
            }
        }
        (width, offset)
    }
}

impl QuadDecoration {
    /// Configures the decoration before it is stored in a style or draw list.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Borrows the decoration for frame extraction or backend consumption.
    pub fn as_view(&self) -> QuadDecorationView<'_> {
        let Self {
            ring_width,
            ring_offset,
            ring_color,
            shadows,
            gradient,
            border_gradient,
            border_style,
            border_colors,
            background_clip,
        } = self;
        QuadDecorationView {
            ring_width: *ring_width,
            ring_offset: *ring_offset,
            ring_color: *ring_color,
            shadows,
            gradient: gradient.as_ref().map(Gradient::as_view),
            border_gradient: border_gradient.as_deref().map(Gradient::as_view),
            border_style: *border_style,
            border_colors: *border_colors,
            background_clip: *background_clip,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Affine2d, BorderWidths};

    #[test]
    fn hard_inset_offset_only_rim_highlights_snap_identically_to_borders() {
        for (scale, expected_hairline_px, expected_two_px) in [
            (1.0_f32, 1.0_f32, 2.0_f32),
            (1.25_f32, 1.0_f32, 3.0_f32),
            (1.5_f32, 1.0_f32, 3.0_f32),
            (1.75_f32, 2.0_f32, 4.0_f32),
            (2.0_f32, 2.0_f32, 4.0_f32),
        ] {
            let snap = PixelSnap::new(scale, Affine2d::IDENTITY).unwrap();
            let BorderWidths([border_1px, _, border_2px, _]) =
                snap.border(BorderWidths([1.0, 0.0, 2.0, 0.0]));

            // Top/bottom 1px inset rim highlights and drag-drop insertion lines (spread == 0).
            for (offset, expected_axis, sign) in [
                ([0.0, 1.0], 1, 1.0_f32),
                ([0.0, -1.0], 1, -1.0_f32),
                ([1.0, 0.0], 0, 1.0_f32),
                ([-1.0, 0.0], 0, -1.0_f32),
            ] {
                let resolved =
                    BoxShadow::new(offset, 0.0, 0.0, Color::WHITE, true).resolve(Some(snap));
                assert_eq!(resolved.spread(), [0.0, 0.0], "scale={scale}");
                let zero_axis = 1 - expected_axis;
                assert_eq!(resolved.offset()[zero_axis], 0.0, "scale={scale}");
                assert_eq!(
                    resolved.offset()[expected_axis],
                    border_1px * sign,
                    "scale={scale} offset={offset:?}"
                );
                assert!(
                    (resolved.offset()[expected_axis].abs() * scale - expected_hairline_px).abs()
                        < 1e-5,
                    "scale={scale} offset={offset:?} resolved={:?}",
                    resolved.offset()
                );
            }

            // 2px offset-only inset highlight also snaps via border rule.
            let two_px =
                BoxShadow::new([0.0, 2.0], 0.0, 0.0, Color::WHITE, true).resolve(Some(snap));
            assert_eq!(two_px.spread(), [0.0, 0.0]);
            assert_eq!(two_px.offset(), [0.0, border_2px]);
            assert!((two_px.offset()[1] * scale - expected_two_px).abs() < 1e-5);

            // Soft shadows (blur > 0) and outer shadows remain untouched.
            let blurred =
                BoxShadow::new([0.0, 1.0], 4.0, 0.0, Color::WHITE, true).resolve(Some(snap));
            assert_eq!(blurred.offset(), [0.0, 1.0]);

            let outer =
                BoxShadow::new([0.0, 1.0], 0.0, 0.0, Color::WHITE, false).resolve(Some(snap));
            assert_eq!(outer.offset(), [0.0, 1.0]);
        }
    }
}
