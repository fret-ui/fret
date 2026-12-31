//! CPU sprite UV mapping and compact alpha hit tests.

use std::f32::consts::TAU;

use crate::{
    GpuBgImagePayload, Rect, TextureFit, TexturePaint, TextureSampling, UvRect,
    clamp_nine_slice_insets,
};

const SLICE_EPSILON: f32 = 0.00001;
const FIT_EDGE_EPSILON: f32 = 0.000001;

/// How an axis of the middle slice fits its destination extent.
#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AxisStretchMode {
    /// Stretches one copy to fit the destination extent.
    #[default]
    Stretch,
    /// Repeat using the natural size in logical pixels, cropping the last tile.
    Tile,
    /// Fit the nearest whole number of tiles to the destination.
    TileFit,
}

/// Repetition and center coverage for a nine-sliced sprite.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct NineSliceStyle {
    /// How slices spanning the middle column fit along X.
    pub horizontal_stretch: AxisStretchMode,
    /// How slices spanning the middle row fit along Y.
    pub vertical_stretch: AxisStretchMode,
    /// Whether to leave the middle cell transparent.
    pub omit_center: bool,
}

impl NineSliceStyle {
    /// Selects both stretch modes and whether to skip the center.
    pub const fn new(
        horizontal_stretch: AxisStretchMode,
        vertical_stretch: AxisStretchMode,
        omit_center: bool,
    ) -> Self {
        Self {
            horizontal_stretch,
            vertical_stretch,
            omit_center,
        }
    }

    /// Sets the horizontal stretch.
    #[must_use]
    pub const fn with_horizontal_stretch(mut self, horizontal_stretch: AxisStretchMode) -> Self {
        self.horizontal_stretch = horizontal_stretch;
        self
    }

    /// Sets the vertical stretch.
    #[must_use]
    pub const fn with_vertical_stretch(mut self, vertical_stretch: AxisStretchMode) -> Self {
        self.vertical_stretch = vertical_stretch;
        self
    }

    /// Sets the center omission flag.
    #[must_use]
    pub const fn with_omit_center(mut self, omit_center: bool) -> Self {
        self.omit_center = omit_center;
        self
    }
}

/// A sweep in the fitted sprite's normalized coordinate space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpriteRadialFill {
    pub(crate) amount: f32,
    pub(crate) start_angle: f32,
    pub(crate) clockwise: bool,
}

impl SpriteRadialFill {
    /// Selects the sweep direction without changing its starting angle.
    #[must_use]
    pub const fn with_clockwise(mut self, clockwise: bool) -> Self {
        self.clockwise = clockwise;
        self
    }

    /// Rotates the sweep clockwise by the supplied angle in radians.
    #[must_use]
    pub fn rotated(mut self, radians: f32) -> Self {
        self.start_angle += radians;
        self.sanitized()
    }

    /// Specifies a sweep starting at a clockwise angle from the top.
    pub const fn new(amount: f32, start_angle: f32, clockwise: bool) -> Self {
        Self {
            amount,
            start_angle,
            clockwise,
        }
    }

    /// Visible fraction of a full turn, from zero (empty) to one (full).
    pub const fn amount(&self) -> f32 {
        self.amount
    }

    /// Radians clockwise from the top (negative Y).
    pub const fn start_angle(&self) -> f32 {
        self.start_angle
    }

    /// Whether the sweep advances clockwise from `start_angle`.
    pub const fn clockwise(&self) -> bool {
        self.clockwise
    }

    /// Clamps the visible fraction and wraps the start angle into one turn.
    #[must_use]
    pub fn sanitized(self) -> Self {
        let start_angle = if self.start_angle.is_finite() {
            self.start_angle.rem_euclid(TAU)
        } else {
            0.0
        };
        Self {
            amount: if self.amount.is_nan() {
                0.0
            } else {
                self.amount.clamp(0.0, 1.0)
            },
            start_angle,
            ..self
        }
    }

    fn contains(self, [x, y]: [f32; 2]) -> bool {
        let fill = self.sanitized();
        if fill.amount <= 0.0 {
            return false;
        }
        if fill.amount >= 1.0 || [x, y] == [0.5; 2] {
            return true;
        }
        let angle = (x - 0.5).atan2(0.5 - y);
        let direction = if fill.clockwise { 1.0 } else { -1.0 };
        let turns = direction * (angle - fill.start_angle) / TAU;
        turns - turns.floor() <= fill.amount
    }
}

/// Maps a local point to the sampled atlas UV using the sprite shader's fit and slice math.
///
/// Supply the destination bounds after any snapping, the texture view extent in texels, and
/// the texture paint with its effective inset scale. `mirror_rtl` reverses U and
/// swaps the left/right insets, matching sprite extraction. Reversed UV axes are otherwise
/// sampled as supplied. Full and tiled axes leave addressing to the sampler. Returns `None`
/// for letterboxing, omitted centers, and points outside the sprite or its radial sweep.
#[must_use]
pub fn map_sprite_local_to_uv(
    point: [f32; 2],
    bounds: Rect,
    mut uv: UvRect,
    fit: TextureFit,
    atlas_size: [f32; 2],
    paint: TexturePaint,
    mirror_rtl: bool,
) -> Option<[f32; 2]> {
    let size = [bounds.width, bounds.height];
    let offset = [point[0] - bounds.x, point[1] - bounds.y];
    if atlas_size
        .into_iter()
        .any(|value| !value.is_finite() || value <= 0.0)
        || size
            .into_iter()
            .any(|value| !value.is_finite() || value <= 0.0)
        || !offset
            .into_iter()
            .zip(size)
            .all(|(value, extent)| (0.0..=extent).contains(&value))
    {
        return None;
    }

    if mirror_rtl {
        std::mem::swap(&mut uv.u0, &mut uv.u1);
    }
    let image_size = [
        (uv.u1 - uv.u0).abs() * atlas_size[0],
        (uv.v1 - uv.v0).abs() * atlas_size[1],
    ];
    if !image_size.into_iter().all(f32::is_finite) {
        return None;
    }
    let (mut unit, size) = fit_image(offset, size, image_size, fit)?;

    if paint.radial_fill.is_some_and(|fill| !fill.contains(unit)) {
        return None;
    }
    if paint.nine_slice.is_some() || paint.nine_slice_style != NineSliceStyle::default() {
        let mut insets = paint.nine_slice.unwrap_or_default().sanitized();
        if mirror_rtl {
            std::mem::swap(&mut insets.left, &mut insets.right);
        }
        let options = paint.nine_slice_style;
        let axes = [[insets.left, insets.right], [insets.top, insets.bottom]];
        let modes = [options.horizontal_stretch, options.vertical_stretch];
        let sliced: [(f32, bool); 2] = std::array::from_fn(|axis| {
            if axes[axis] == [0.0; 2] && modes[axis] == AxisStretchMode::Stretch {
                (unit[axis], true)
            } else {
                let (source, center) = slice_axis(
                    unit[axis],
                    size[axis],
                    image_size[axis],
                    axes[axis],
                    insets.inset_scale,
                    modes[axis],
                );
                (source / image_size[axis].max(SLICE_EPSILON), center)
            }
        });
        if options.omit_center && sliced.into_iter().all(|(_, center)| center) {
            return None;
        }
        unit = sliced.map(|(unit, _)| unit);
    }

    let coord = uv.interpolate(unit);
    let sample = match paint.sampling {
        TextureSampling::Linear => linear_region_uv(coord, uv, atlas_size),
        TextureSampling::Nearest => nearest_region_uv(coord, uv, atlas_size),
    };
    sample.into_iter().all(f32::is_finite).then_some(sample)
}

impl UvRect {
    /// Interpolates a normalized destination point with the same weights as the GPU.
    /// Constant axes retain their exact coordinate, even at a texel boundary.
    #[must_use]
    pub fn interpolate(self, [u, v]: [f32; 2]) -> [f32; 2] {
        let mix = |start: f32, end, unit| {
            if start == end {
                start
            } else {
                start.mul_add(1.0 - unit, end * unit)
            }
        };
        [mix(self.u0, self.u1, u), mix(self.v0, self.v1, v)]
    }
}

/// Insets partial atlas axes by half a texel for linear filtering at the supplied mip extent.
/// Full and tiled axes leave addressing to the sampler.
#[must_use]
pub fn linear_region_uv(coord: [f32; 2], uv: UvRect, size: [f32; 2]) -> [f32; 2] {
    [
        atlas_coord(coord[0], uv.u0.min(uv.u1), uv.u0.max(uv.u1), size[0]),
        atlas_coord(coord[1], uv.v0.min(uv.v1), uv.v0.max(uv.v1), size[1]),
    ]
}

/// Limits nearest sampling to occupied texels on partial atlas axes.
/// Pass a finite coordinate, its UV rectangle, and the positive view extent in texels.
/// The result keeps tiled and full axes available to the registered address mode.
#[must_use]
pub fn nearest_region_uv(coord: [f32; 2], uv: UvRect, size: [f32; 2]) -> [f32; 2] {
    [
        nearest_region_axis(coord[0], uv.u0, uv.u1, size[0]),
        nearest_region_axis(coord[1], uv.v0, uv.v1, size[1]),
    ]
}

fn nearest_region_axis(coord: f32, a: f32, b: f32, size: f32) -> f32 {
    let (lo, hi) = (a.min(b), a.max(b));
    if lo >= 0.0 && hi <= 1.0 && hi - lo < 1.0 && size >= 1.0 {
        let first = (lo * size).floor().clamp(0.0, size - 1.0);
        let last = ((hi * size).ceil() - 1.0).clamp(first, size - 1.0);
        let pixel = (coord * size).floor();
        if pixel < first || pixel > last {
            return (pixel.clamp(first, last) + 0.5) / size;
        }
    }
    coord
}

fn slice_axis(
    unit: f32,
    dst_size: f32,
    src_size: f32,
    borders: [f32; 2],
    scale: f32,
    mode: AxisStretchMode,
) -> (f32, bool) {
    let largest = borders[0].max(borders[1]);
    let (dst, src) = if largest > 0.0 {
        let weights = borders.map(|border| border / largest);
        let total = weights[0] + weights[1];
        (
            weights.map(|weight| weight * (largest / scale).min(dst_size / total)),
            weights.map(|weight| weight * largest.min(src_size / total)),
        )
    } else {
        ([0.0; 2], [0.0; 2])
    };
    slice_axis_with_insets(unit, dst_size, src_size, dst, src, scale, mode)
}

fn slice_axis_with_insets(
    unit: f32,
    dst_size: f32,
    src_size: f32,
    dst: [f32; 2],
    src: [f32; 2],
    scale: f32,
    mode: AxisStretchMode,
) -> (f32, bool) {
    let point = unit * dst_size;
    if point < dst[0] && dst[0] > 0.0 {
        return (point / dst[0] * src[0], false);
    }
    if point > dst_size - dst[1] {
        return (
            src_size - (dst_size - point) / dst[1].max(SLICE_EPSILON) * src[1],
            false,
        );
    }
    let dst_center = (dst_size - dst[0] - dst[1]).max(SLICE_EPSILON);
    let src_center = src_size - src[0] - src[1];
    if mode == AxisStretchMode::Stretch || src_center <= SLICE_EPSILON {
        return (src[0] + (point - dst[0]) / dst_center * src_center, true);
    }
    let natural = (src_center / scale).max(SLICE_EPSILON);
    let repeats = dst_center / natural;
    let phase = if mode == AxisStretchMode::Tile {
        (point - dst[0]) / natural
    } else {
        (point - dst[0]) / dst_center * (repeats + 0.5).floor().max(1.0)
    };
    let inset = 0.5_f32.min(src_center * 0.5);
    let texel = ((phase - phase.floor()) * src_center).clamp(inset, src_center - inset);
    (src[0] + texel, true)
}

fn fit_image(
    point: [f32; 2],
    size: [f32; 2],
    image: [f32; 2],
    fit: TextureFit,
) -> Option<([f32; 2], [f32; 2])> {
    if fit == TextureFit::Fill || image.into_iter().any(|extent| extent == 0.0) {
        return Some((std::array::from_fn(|axis| point[axis] / size[axis]), size));
    }
    let [x, y] = [size[0] / image[0], size[1] / image[1]];
    let contain = x.min(y);
    let scale = match fit {
        TextureFit::Contain => contain,
        TextureFit::Cover => x.max(y),
        TextureFit::ScaleDown => contain.min(1.0),
        TextureFit::Fill => 1.0,
    };
    let fitted = image.map(|extent| extent * scale);
    if fitted
        .into_iter()
        .any(|extent| !extent.is_finite() || extent <= 0.0)
    {
        return None;
    }
    let start = std::array::from_fn::<_, 2, _>(|axis| (size[axis] - fitted[axis]) * 0.5);
    if fit != TextureFit::Cover {
        for axis in 0..2 {
            let low = start[axis].max(0.0);
            let high = (start[axis] + fitted[axis]).min(size[axis]);
            // Bias both sides toward the included leading edge in destination pixels.
            let epsilon = (FIT_EDGE_EPSILON * size[axis]).min(fitted[axis] * 0.25);
            if point[axis] < low - epsilon || point[axis] >= high - epsilon {
                return None;
            }
        }
    }
    let unit =
        std::array::from_fn(|axis| ((point[axis] - start[axis]) / fitted[axis]).clamp(0.0, 1.0));
    Some((unit, fitted))
}

/// Maps a point in the background box to a themed image's UV. Image fit is centered.
/// Repeated axes tile at natural texel size between the fitted borders.
#[must_use]
pub fn map_bg_image_local_to_uv(
    point: [f32; 2],
    bounds: Rect,
    texture_size: [f32; 2],
    payload: &GpuBgImagePayload,
    rtl: bool,
) -> Option<[f32; 2]> {
    let size = [bounds.width, bounds.height];
    let offset = [point[0] - bounds.x, point[1] - bounds.y];
    if size
        .into_iter()
        .chain(texture_size)
        .any(|value| !value.is_finite() || value <= 0.0)
        || !offset
            .into_iter()
            .zip(size)
            .all(|(value, extent)| (0.0..=extent).contains(&value))
    {
        return None;
    }
    let fit = match payload.modes_packed & 0xff {
        1 => TextureFit::Contain,
        2 => TextureFit::Cover,
        3 => TextureFit::ScaleDown,
        _ => TextureFit::Fill,
    };
    let (unit, size) = fit_image(offset, size, texture_size, fit)?;

    let mut insets = payload.slice_insets;
    if rtl {
        insets.swap(2, 3);
    }
    let repeat = (payload.modes_packed >> 8) & 3;
    if insets == [0.0; 4] && repeat == 0 {
        return Some(unit);
    }
    let [top, bottom, left, right] = clamp_nine_slice_insets(insets, size[0], size[1]);
    let dst = [[left, right], [top, bottom]];
    let [top, bottom, left, right] =
        clamp_nine_slice_insets(insets, texture_size[0], texture_size[1]);
    let src = [[left, right], [top, bottom]];
    Some(std::array::from_fn(|axis| {
        let mode = if repeat & (1 << axis) != 0 {
            AxisStretchMode::Tile
        } else {
            AxisStretchMode::Stretch
        };
        let (texel, _) = slice_axis_with_insets(
            unit[axis],
            size[axis],
            texture_size[axis],
            dst[axis],
            src[axis],
            1.0,
            mode,
        );
        texel / texture_size[axis].max(SLICE_EPSILON)
    }))
}

fn atlas_coord(coord: f32, lo: f32, hi: f32, size: f32) -> f32 {
    if lo >= 0.0 && hi <= 1.0 && hi - lo < 1.0 {
        let inset = (0.5 / size).min(0.5 * (hi - lo));
        coord.max(lo + inset).min(hi - inset)
    } else {
        coord
    }
}

/// Immutable row-major coverage with one bit per source texel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlphaHitMask {
    width: u32,
    height: u32,
    bits: Vec<u64>,
}

impl AlphaHitMask {
    /// Builds from one alpha byte per texel in row-major order.
    ///
    /// A texel hits when its alpha byte is at least `alpha_threshold`. Returns `None` for
    /// an empty image or a size not matching the data.
    #[must_use]
    pub fn from_alpha8(width: u32, height: u32, alpha: &[u8], alpha_threshold: u8) -> Option<Self> {
        Self::from_pixels(width, height, alpha, alpha_threshold, 1)
    }

    /// Builds from row-major RGBA bytes, using only the alpha channel.
    ///
    /// Uses the same threshold comparison and size validation as [`Self::from_alpha8`].
    #[must_use]
    pub fn from_rgba8(width: u32, height: u32, rgba: &[u8], alpha_threshold: u8) -> Option<Self> {
        Self::from_pixels(width, height, rgba, alpha_threshold, 4)
    }

    fn from_pixels(
        width: u32,
        height: u32,
        pixels: &[u8],
        threshold: u8,
        stride: usize,
    ) -> Option<Self> {
        let count = usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?;
        if count == 0 || count.checked_mul(stride)? != pixels.len() {
            return None;
        }
        let mut bits = vec![0; count.div_ceil(64)];
        for (index, pixel) in pixels.chunks_exact(stride).enumerate() {
            if pixel[stride - 1] >= threshold {
                bits[index / 64] |= 1 << (index % 64);
            }
        }
        Some(Self {
            width,
            height,
            bits,
        })
    }

    /// Returns `[width, height]` in texels.
    #[must_use]
    pub const fn size(&self) -> [u32; 2] {
        [self.width, self.height]
    }

    /// Samples the mask with nearest, clamp-to-edge addressing.
    ///
    /// For another addressing mode, apply it to the UV before calling this method.
    /// The mask tests source texels, not filtered, tinted, or composited alpha.
    #[must_use]
    pub fn hit_uv(&self, uv: [f32; 2]) -> bool {
        if !uv.into_iter().all(f32::is_finite) {
            return false;
        }
        let size = self.size();
        let [column, row] = std::array::from_fn(|axis| {
            let extent = size[axis];
            let coord = f64::from(uv[axis].clamp(0.0, 1.0)) * f64::from(extent);
            (coord as usize).min(extent as usize - 1)
        });
        let index = row * self.width as usize + column;
        self.bits[index / 64] & (1 << (index % 64)) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NineSliceInsets;

    fn slice(insets: NineSliceInsets, inset_scale: f32) -> TexturePaint {
        TexturePaint {
            nine_slice: Some(NineSliceInsets {
                inset_scale,
                ..insets
            }),
            ..Default::default()
        }
    }

    fn assert_uv(actual: Option<[f32; 2]>, expected: [f32; 2]) {
        let actual = actual.expect("visible sprite point");
        for (actual, expected) in actual.into_iter().zip(expected) {
            assert!((actual - expected).abs() <= 1e-6, "{actual} != {expected}");
        }
    }

    #[test]
    fn fit_uses_the_atlas_region_and_crops_in_destination_space() {
        let uv = UvRect {
            u0: 0.25,
            v0: 0.25,
            u1: 0.75,
            v1: 0.5,
        };
        let bounds = Rect::new(10.0, 20.0, 8.0, 8.0);
        let map = |point, fit| {
            map_sprite_local_to_uv(
                point,
                bounds,
                uv,
                fit,
                [16.0, 8.0],
                TexturePaint::default(),
                false,
            )
        };
        assert_uv(map([14.0, 24.0], TextureFit::Fill), [0.5, 0.375]);
        assert_eq!(map([14.0, 22.99], TextureFit::Contain), None);
        assert_uv(map([10.0, 23.0], TextureFit::Contain), [0.28125, 0.3125]);
        assert_eq!(map([14.0, 25.0], TextureFit::Contain), None);
        assert_eq!(map([18.0, 24.0], TextureFit::Contain), None);
        assert_uv(map([10.0, 24.0], TextureFit::Cover), [0.4375, 0.375]);
        assert_uv(map([18.0, 24.0], TextureFit::Cover), [0.5625, 0.375]);
        assert_eq!(map([18.01, 24.0], TextureFit::Cover), None);

        let insets = NineSliceInsets::from_array([2.0, 2.0, 0.0, 0.0]);
        assert_uv(
            map_sprite_local_to_uv(
                [10.0, 24.0],
                bounds,
                uv,
                TextureFit::Cover,
                [16.0, 8.0],
                slice(insets, 1.0),
                false,
            ),
            [0.25 + (2.0 + 10.0 / 28.0 * 4.0) / 16.0, 0.375],
        );
    }

    #[test]
    fn scale_down_keeps_small_regions_at_natural_size_and_contains_large_ones() {
        let bounds = Rect::new(10.0, 20.0, 8.0, 8.0);
        let uv = UvRect {
            u0: 0.25,
            v0: 0.25,
            u1: 0.75,
            v1: 0.75,
        };
        let fit = TextureFit::ScaleDown;
        for (atlas, expected) in [
            ([8.0, 4.0], Rect::new(12.0, 23.0, 4.0, 2.0)),
            ([32.0, 16.0], Rect::new(10.0, 22.0, 8.0, 4.0)),
        ] {
            assert_eq!(
                fit.fit_rect(bounds, atlas.map(|extent| extent / 2.0)),
                expected
            );
            let map = |point| {
                map_sprite_local_to_uv(
                    point,
                    bounds,
                    uv,
                    fit,
                    atlas,
                    TexturePaint::default(),
                    false,
                )
            };
            assert_eq!(map([14.0, expected.y - 0.25]), None);
            assert_eq!(map([14.0, expected.y + expected.height]), None);
            assert_eq!(map([expected.x + expected.width, 24.0]), None);
            assert_uv(map([14.0, expected.y]), [0.5, 0.25 + 0.5 / atlas[1]]);
            assert_uv(map([14.0, 24.0]), [0.5, 0.5]);
        }
    }

    #[test]
    fn fitted_sprite_and_background_share_half_open_pixel_center_edges() {
        for (width, height, dpi, source_width, scale_down, contain) in [
            (10, 1, 1.0, 1.0, 4..5, 4..5),
            (11, 1, 1.0, 2.0, 4..6, 4..6),
            (11, 1, 1.0, 1.0, 5..6, 5..6),
            (10, 1, 1.0, 2.0, 4..6, 4..6),
            (16, 3, 1.5, 1.0, 7..9, 6..9),
            (13, 3, 1.5, 2.0, 5..8, 3..9),
        ] {
            let bounds = Rect::new(0.0, 0.0, width as f32 / dpi, height as f32 / dpi);
            let source = [source_width, 1.0];
            for (fit, visible) in [
                (TextureFit::ScaleDown, scale_down),
                (TextureFit::Contain, contain),
            ] {
                let background = GpuBgImagePayload {
                    asset_id: 0,
                    modes_packed: fit as u32,
                    reserved: [0; 2],
                    tint_rgba: [1.0; 4],
                    slice_insets: [0.0; 4],
                };
                for x in 0..width {
                    let point = [(x as f32 + 0.5) / dpi, height as f32 * 0.5 / dpi];
                    let sprite = map_sprite_local_to_uv(
                        point,
                        bounds,
                        UvRect::FULL,
                        fit,
                        source,
                        TexturePaint::default(),
                        false,
                    );
                    let background =
                        map_bg_image_local_to_uv(point, bounds, source, &background, false);
                    assert_eq!(
                        sprite.is_some(),
                        visible.contains(&x),
                        "{fit:?}, {width}x{height} at {dpi}, column {x}"
                    );
                    assert_eq!(sprite, background);
                }
            }
        }
    }

    #[test]
    fn atlas_clamps_partial_axes_but_preserves_full_reversed_and_tiled_axes() {
        let bounds = Rect::new(0.0, 0.0, 8.0, 8.0);
        let map = |point, uv| {
            map_sprite_local_to_uv(
                point,
                bounds,
                uv,
                TextureFit::Fill,
                [8.0; 2],
                TexturePaint::default(),
                false,
            )
        };
        let uv = UvRect {
            u0: 0.25,
            v0: 1.0,
            u1: 0.28125,
            v1: 0.0,
        };
        assert_uv(map([0.0, 0.0], uv), [0.265625, 1.0]);
        assert_uv(map([8.0, 8.0], uv), [0.265625, 0.0]);
        let uv = UvRect {
            u0: 1.5,
            v0: 0.75,
            u1: -0.5,
            v1: 0.25,
        };
        assert_uv(map([0.0, 0.0], uv), [1.5, 0.6875]);
        assert_uv(map([8.0, 8.0], uv), [-0.5, 0.3125]);

        let tiny = UvRect {
            u1: f32::from_bits(3),
            ..UvRect::FULL
        };
        let [u, _] = map([4.0; 2], tiny).unwrap();
        assert!((tiny.u0..=tiny.u1).contains(&u));
    }

    #[test]
    fn asymmetric_nine_slice_follows_the_draws_uv_and_border_order() {
        let bounds = Rect::new(0.0, 0.0, 100.0, 40.0);
        let insets = NineSliceInsets::from_array([2.0, 6.0, 3.0, 1.0]);
        let map = |point, uv, insets, mirror_rtl| {
            map_sprite_local_to_uv(
                point,
                bounds,
                uv,
                TextureFit::Fill,
                [20.0, 16.0],
                slice(insets, 2.0),
                mirror_rtl,
            )
        };
        for (point, expected) in [
            ([0.5, 0.75], [0.05, 0.09375]),
            ([49.0, 20.5], [0.4, 0.5625]),
            ([98.5, 39.75], [0.85, 0.96875]),
        ] {
            assert_uv(map(point, UvRect::FULL, insets, false), expected);
            assert_uv(
                map([100.0 - point[0], point[1]], UvRect::FULL, insets, true),
                expected,
            );
            let rtl = UvRect {
                u0: 1.0,
                u1: 0.0,
                ..UvRect::FULL
            };
            let rtl_insets = NineSliceInsets {
                left: insets.right,
                right: insets.left,
                ..insets
            };
            let reversed = UvRect {
                v0: 1.0,
                v1: 0.0,
                ..rtl
            };
            let reversed_insets = NineSliceInsets {
                top: insets.bottom,
                bottom: insets.top,
                ..rtl_insets
            };
            assert_uv(
                map([100.0 - point[0], point[1]], rtl, rtl_insets, false),
                expected,
            );
            assert_uv(
                map(
                    [100.0 - point[0], 40.0 - point[1]],
                    reversed,
                    reversed_insets,
                    false,
                ),
                expected,
            );
        }
        assert_uv(
            map(
                [0.5, 0.75],
                UvRect {
                    u0: 1.0,
                    u1: 0.0,
                    ..UvRect::FULL
                },
                insets,
                false,
            ),
            [0.95, 0.09375],
        );
    }

    #[test]
    fn nine_slice_compresses_oversized_borders_proportionally_and_sanitizes_inputs() {
        let bounds = Rect::new(0.0, 0.0, 2.0, 8.0);
        let insets = NineSliceInsets::from_array([4.0, 12.0, -3.0, f32::INFINITY]);
        let map = |point| {
            map_sprite_local_to_uv(
                point,
                bounds,
                UvRect::FULL,
                TextureFit::Fill,
                [8.0; 2],
                slice(insets, f32::NAN),
                false,
            )
        };
        assert_uv(map([0.25, 4.0]), [0.125, 0.5]);
        assert_uv(map([0.5, 4.0]), [0.25, 0.5]);
        assert_uv(map([1.75, 4.0]), [0.875, 0.5]);
    }

    #[test]
    fn invalid_sprite_geometry_misses_but_zero_uv_extent_uses_the_shader_fallback() {
        let bounds = Rect::new(0.0, 0.0, 10.0, 10.0);
        let map = |bounds, point, uv, size| {
            map_sprite_local_to_uv(
                point,
                bounds,
                uv,
                TextureFit::Contain,
                size,
                TexturePaint::default(),
                false,
            )
        };
        assert_eq!(map(bounds, [0.0; 2], UvRect::FULL, [0.0, 4.0]), None);
        assert_eq!(map(bounds, [f32::NAN, 0.0], UvRect::FULL, [4.0; 2]), None);
        assert_eq!(map(Rect::default(), [0.0; 2], UvRect::FULL, [4.0; 2]), None);
        assert_eq!(
            map(
                bounds,
                [0.0; 2],
                UvRect {
                    u0: f32::NAN,
                    ..UvRect::FULL
                },
                [4.0; 2]
            ),
            None
        );
        assert_uv(
            map(
                bounds,
                [0.0, 5.0],
                UvRect {
                    u0: 0.5,
                    u1: 0.5,
                    ..UvRect::FULL
                },
                [4.0; 2],
            ),
            [0.5, 0.5],
        );
    }

    #[test]
    fn nine_slice_repeats_fit_or_crop_and_never_sample_neighboring_slices() {
        let sample = |point, mode, omit_center| {
            let mut paint = slice(NineSliceInsets::all(1.0), 1.0);
            paint.nine_slice_style = NineSliceStyle {
                horizontal_stretch: mode,
                vertical_stretch: AxisStretchMode::Tile,
                omit_center,
            };
            map_sprite_local_to_uv(
                point,
                Rect::new(0.0, 0.0, 18.0, 12.0),
                UvRect::FULL,
                TextureFit::Fill,
                [8.0; 2],
                paint,
                false,
            )
        };
        assert_uv(
            sample([7.5, 8.0], AxisStretchMode::Tile, false),
            [0.1875, 0.25],
        );
        assert_uv(
            sample([7.5, 8.0], AxisStretchMode::TileFit, false),
            [0.2890625, 0.25],
        );
        assert_uv(
            sample([7.0, 1.0], AxisStretchMode::Tile, false),
            [0.1875; 2],
        );
        assert_eq!(sample([8.0, 8.0], AxisStretchMode::Tile, true), None);
        assert_uv(
            sample([0.5, 8.0], AxisStretchMode::Tile, true),
            [0.0625, 0.25],
        );
    }

    #[test]
    fn radial_fill_includes_sweep_boundaries_in_both_directions() {
        let visible = |point, amount, start_angle, clockwise| {
            map_sprite_local_to_uv(
                point,
                Rect::new(0.0, 0.0, 10.0, 10.0),
                UvRect::FULL,
                TextureFit::Fill,
                [8.0; 2],
                TexturePaint {
                    radial_fill: Some(SpriteRadialFill {
                        amount,
                        start_angle,
                        clockwise,
                    }),
                    ..Default::default()
                },
                false,
            )
            .is_some()
        };
        let [top, right, bottom, left, center] =
            [[5.0, 1.0], [9.0, 5.0], [5.0, 9.0], [1.0, 5.0], [5.0; 2]];
        assert!(visible(top, 0.25, 0.0, true));
        assert!(visible(right, 0.25, 0.0, true));
        assert!(!visible(left, 0.25, 0.0, true));
        assert!(visible(left, 0.25, 0.0, false));
        assert!(!visible(right, 0.25, 0.0, false));
        assert!(visible(bottom, 0.5, 0.0, false));
        assert!(visible(top, 0.25, std::f32::consts::FRAC_PI_2, false));
        assert!(!visible(center, 0.0, 0.0, true));
        assert!(visible(center, 0.001, 0.0, true));
        assert!(visible(left, 1.0, 0.0, true));
    }

    #[test]
    fn alpha_mask_packs_rows_and_uses_inclusive_threshold_and_clamped_nearest_texels() {
        let mut alpha = [0; 75];
        for index in [0, 2, 7, 8, 63, 64, 74] {
            alpha[index] = 128;
        }
        alpha[1] = 127;
        let rgba: Vec<_> = alpha
            .iter()
            .flat_map(|&alpha| [255, 255, 255, alpha])
            .collect();
        let mask = AlphaHitMask::from_alpha8(5, 15, &alpha, 128).unwrap();
        assert_eq!(mask, AlphaHitMask::from_rgba8(5, 15, &rgba, 128).unwrap());
        assert_eq!(mask.size(), [5, 15]);
        assert_eq!(mask.bits, [0x8000_0000_0000_0185, 0x0401]);
        for (index, alpha) in alpha.into_iter().enumerate() {
            let uv = [
                ((index % 5) as f32 + 0.5) / 5.0,
                ((index / 5) as f32 + 0.5) / 15.0,
            ];
            assert_eq!(mask.hit_uv(uv), alpha >= 128);
        }
        assert!(mask.hit_uv([-2.0, -1.0]));
        assert!(mask.hit_uv([1.0, 1.0]));
        assert!(!mask.hit_uv([2.0, -1.0]));
        assert!(!mask.hit_uv([f32::NAN, 0.0]));
        assert!(!mask.hit_uv([0.0, f32::INFINITY]));
    }

    #[test]
    fn alpha_mask_rejects_invalid_construction_and_hits_mapped_atlas_texels() {
        assert!(AlphaHitMask::from_alpha8(0, 1, &[], 128).is_none());
        assert!(AlphaHitMask::from_alpha8(1, 1, &[255, 0], 128).is_none());
        assert!(AlphaHitMask::from_rgba8(1, 1, &[255; 3], 128).is_none());
        assert!(AlphaHitMask::from_rgba8(u32::MAX, u32::MAX, &[], 128).is_none());
        let transparent = AlphaHitMask::from_alpha8(1, 1, &[0], 0).unwrap();
        assert!(transparent.hit_uv([0.0; 2]));

        let mask = AlphaHitMask::from_alpha8(4, 1, &[255, 0, 255, 254], 255).unwrap();
        let uv = UvRect {
            u0: 0.25,
            u1: 0.75,
            ..UvRect::FULL
        };
        let map = |x| {
            map_sprite_local_to_uv(
                [x, 0.5],
                Rect::new(0.0, 0.0, 10.0, 1.0),
                uv,
                TextureFit::Fill,
                mask.size().map(|extent| extent as f32),
                TexturePaint::default(),
                false,
            )
            .is_some_and(|uv| mask.hit_uv(uv))
        };
        assert!(!map(0.0));
        assert!(map(10.0));
        assert!(!map(10.01));
    }

    #[test]
    fn nearest_reversed_sub_atlas_leading_edge_hits_its_occupied_texel() {
        let mask = AlphaHitMask::from_alpha8(4, 1, &[0, 0, 255, 0], 128).unwrap();
        let map = |point, uv, fit| {
            map_sprite_local_to_uv(
                point,
                Rect::new(0.0, 0.0, 3.0, 1.0),
                uv,
                fit,
                [4.0, 1.0],
                TexturePaint {
                    sampling: TextureSampling::Nearest,
                    ..Default::default()
                },
                false,
            )
            .map(|uv| mask.hit_uv(uv))
        };
        let reversed = UvRect {
            u0: 0.75,
            u1: 0.25,
            ..UvRect::FULL
        };
        assert_eq!(map([0.5, 0.5], reversed, TextureFit::ScaleDown), Some(true));
        assert_eq!(map([2.5, 0.5], reversed, TextureFit::ScaleDown), None);
        let constant = UvRect {
            u0: 0.5,
            u1: 0.5,
            ..UvRect::FULL
        };
        assert_eq!(map([0.5, 0.5], constant, TextureFit::Fill), Some(true));
    }
}
