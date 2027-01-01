use std::{fmt, sync::Arc};

use fret_render::raster::{RasterContent, RasterImage};
use fret_render::{
    Color, Rect,
    glyph::{GlyphCoverage, GlyphMaskKind, GlyphMaskMeta},
    raster::GlyphPlacement,
};

use crate::pixel::{Pixel, SRGB8_TO_LINEAR, lerp, premultiply, scale};

fn mtsdf_field([r, g, b, a]: Pixel) -> f32 {
    let msdf = r.min(g).max(r.max(g).min(b));
    if (msdf - a).abs() > 0.25 { a } else { msdf }
}

#[derive(Clone)]
enum Samples {
    Alpha(Arc<[u8]>),
    Color(Arc<[[u8; 4]]>),
    Distance(Arc<[u8]>),
    Mtsdf(Arc<[[u8; 4]]>),
}

/// A shared raster mask placed in the active transform's local coordinates.
#[derive(Clone)]
pub(crate) struct PlacedMask {
    pub(crate) bounds: Rect,
    pub(super) hint_independent: bool,
    extent: [i32; 2],
    samples: Samples,
    meta: GlyphMaskMeta,
}

impl fmt::Debug for PlacedMask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlacedMask")
            .field("bounds", &self.bounds)
            .field("extent", &self.extent)
            .field("color", &matches!(self.samples, Samples::Color(_)))
            .finish_non_exhaustive()
    }
}

pub(crate) struct AlphaRows<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub strength: f32,
}

impl PlacedMask {
    pub(super) fn from_image(image: &RasterImage, bounds: Rect) -> Self {
        let samples = if image.content() == RasterContent::Color {
            Samples::Color(Arc::from(image.data().as_chunks::<4>().0))
        } else {
            Samples::Alpha(Arc::from(image.data()))
        };
        let extent = [
            image.placement().width as i32,
            image.placement().height as i32,
        ];
        let kind = if image.content() == RasterContent::Color {
            GlyphMaskKind::ColorBitmap
        } else {
            GlyphMaskKind::LinearIcon
        };
        Self {
            bounds,
            hint_independent: false,
            extent,
            samples,
            meta: GlyphMaskMeta::new(kind, 0, false),
        }
    }

    pub(super) fn from_baked(tile: fret_render::raster::BakedGlyph<'_>) -> Self {
        use fret_render::raster::BakedPixelEncoding::*;
        let samples = match tile.encoding {
            ColorRgba8 => Samples::Color(Arc::from(tile.pixels.as_chunks::<4>().0)),
            CoverageR8 => Samples::Alpha(Arc::from(tile.pixels)),
            SdfR8 => Samples::Distance(Arc::from(tile.pixels)),
            MtsdfRgba8 => Samples::Mtsdf(Arc::from(tile.pixels.as_chunks::<4>().0)),
        };
        let kind = if matches!(samples, Samples::Color(_)) {
            GlyphMaskKind::ColorBitmap
        } else {
            GlyphMaskKind::MonochromeText
        };
        Self {
            bounds: tile.bounds,
            hint_independent: tile.hint_independent,
            extent: [tile.width as i32, tile.height as i32],
            samples,
            meta: GlyphMaskMeta::new(kind, 0, false),
        }
    }

    pub(super) fn set_sampling(&mut self, mode: fret_render::TextRenderMode) {
        if matches!(mode, fret_render::TextRenderMode::PixelCrisp { .. }) {
            self.meta = self
                .meta
                .with_sampling_flags(GlyphMaskMeta::SAMPLING_NEAREST);
        }
    }

    pub(super) fn place_glyph(mut self, placement: GlyphPlacement) -> Option<Self> {
        let kind = match self.samples {
            Samples::Alpha(_) | Samples::Distance(_) | Samples::Mtsdf(_) => {
                GlyphMaskKind::MonochromeText
            }
            Samples::Color(_) => GlyphMaskKind::ColorBitmap,
        };
        self.meta = placement.mask_meta(kind, self.bounds, self.extent.map(|n| n as u32));
        let bounds = placement.bounds(self.bounds);
        self.placed(bounds)
    }

    pub(super) fn placed(mut self, bounds: Rect) -> Option<Self> {
        if bounds.width <= 0.0
            || bounds.height <= 0.0
            || ![
                bounds.x,
                bounds.y,
                bounds.x + bounds.width,
                bounds.y + bounds.height,
            ]
            .into_iter()
            .all(f32::is_finite)
        {
            return None;
        }
        self.bounds = bounds;
        Some(self)
    }

    pub(super) fn sample_bytes(&self) -> usize {
        match &self.samples {
            Samples::Alpha(data) | Samples::Distance(data) => data.len(),
            Samples::Color(data) | Samples::Mtsdf(data) => data.len() * 4,
        }
    }

    /// Only accept forward 1:1 mappings. Verify the two axes against the
    /// exact scalar sampling expression, including fractional origins and
    /// large translations, before exposing contiguous rows.
    pub(crate) fn alpha_rows(
        &self,
        space: crate::geometry::Space,
        scale: f32,
        pixels: crate::geometry::PixelRect,
    ) -> Option<AlphaRows<'_>> {
        let Samples::Alpha(data) = &self.samples else {
            return None;
        };
        if !self.meta.exact_texel()
            || self.meta.sampling_flags() & GlyphMaskMeta::SAMPLING_NEAREST != 0
            || pixels.is_empty()
        {
            return None;
        }
        let [a, b, c, d, tx, ty] = space.inverse.to_cols_array();
        if [a, b, c, d] != [1.0, 0.0, 0.0, 1.0] {
            return None;
        }
        let Rect {
            x,
            y,
            width,
            height,
        } = self.bounds;
        let [w, h] = self.extent;
        let axis = |lo: i64, hi: i64, origin: f32, len: f32, n: i32, t: f32| {
            if (len * scale - n as f32).abs() > 0.001 || (hi - lo) > i64::from(n) {
                return None;
            }
            // Whole physical translations at ordinary integral scales have
            // exact half-pixel centers. The two normalized-coordinate roundings
            // stay far below half a texel for masks this small.
            if matches!(scale, 1.0 | 2.0 | 4.0)
                && len * scale == n as f32
                && n <= 65536
                && [t * scale, origin * scale]
                    .into_iter()
                    .all(|v| v.fract() == 0.0 && v.abs() <= 1_048_576.0)
            {
                let start = lo + (t * scale) as i64 - (origin * scale) as i64;
                return (start >= 0 && start + (hi - lo) <= i64::from(n)).then_some(start as usize);
            }
            let texel = |p: i64| {
                let v = (p as f32 + 0.5) / scale + t;
                (v >= origin && v < origin + len)
                    .then(|| (((v - origin) / len * n as f32) as i32).min(n - 1))
            };
            let start = texel(lo)?;
            if (lo + 1..hi).any(|p| texel(p) != Some(start + (p - lo) as i32)) {
                return None;
            }
            Some(start as usize)
        };
        let x = axis(pixels.x0, pixels.x1, x, width, w, tx)?;
        let y = axis(pixels.y0, pixels.y1, y, height, h, ty)?;
        Some(AlphaRows {
            data: &data[y * w as usize + x..],
            stride: w as usize,
            strength: self.meta.strength(),
        })
    }

    pub(crate) fn has_native_color(&self, tint_color_glyphs: bool) -> bool {
        !tint_color_glyphs && self.meta.kind() == GlyphMaskKind::ColorBitmap
    }

    pub(crate) fn sample_distance(
        &self,
        point: [f32; 2],
        [dx, dy]: [[f32; 2]; 2],
        [x, y]: [usize; 2],
        color: Color,
        coverage: GlyphCoverage,
    ) -> Option<Pixel> {
        if !matches!(self.samples, Samples::Distance(_) | Samples::Mtsdf(_)) {
            return None;
        };
        let Rect {
            x: left,
            y: top,
            width,
            height,
        } = self.bounds;
        let [w, h] = self.extent;
        let sample = |[px, py]: [f32; 2]| {
            let u = ((px - left) / width * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
            let v = ((py - top) / height * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
            let (x0, y0) = (u as i32, v as i32);
            let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
            let tx = u - x0 as f32;
            let ty = v - y0 as f32;
            let index = |x, y| (y * w + x) as usize;
            match &self.samples {
                Samples::Distance(data) => {
                    let read = |x, y| f32::from(data[index(x, y)]) / 255.0;
                    let row = |y| read(x0, y) + (read(x1, y) - read(x0, y)) * tx;
                    row(y0) + (row(y1) - row(y0)) * ty
                }
                Samples::Mtsdf(data) => {
                    // As in glyph.wgsl, interpolate before selecting the median,
                    // including for both derivative peers.
                    let read = |x, y| data[index(x, y)].map(|v| f32::from(v) / 255.0);
                    let row = |y| lerp(read(x0, y), read(x1, y), tx);
                    mtsdf_field(lerp(row(y0), row(y1), ty))
                }
                _ => unreachable!(),
            }
        };
        let field = sample(point);
        // Derivatives use pairs of fragments from the same viewport-aligned quad.
        let peer = |step: [f32; 2], i: usize| {
            sample(std::array::from_fn(|axis| {
                point[axis] + step[axis] * if i & 1 == 0 { 1.0 } else { -1.0 }
            }))
        };
        let aa = ((peer(dx, x) - field).abs() + (peer(dy, y) - field).abs()).max(1.0 / 255.0);
        let mask = ((field - 128.0 / 255.0) / aa + 0.5).clamp(0.0, 1.0);
        Some(premultiply(
            color.modulate_alpha(coverage.apply(mask, self.meta.strength())),
        ))
    }

    /// Returns a premultiplied linear pixel at a point in the mask's local coordinates.
    pub(crate) fn sample(
        &self,
        point: [f32; 2],
        color: Color,
        tint_color_glyphs: bool,
        coverage: GlyphCoverage,
    ) -> Pixel {
        let Rect {
            x,
            y,
            width,
            height,
        } = self.bounds;
        let [px, py] = point;
        if !(px >= x && py >= y && px < x + width && py < y + height) {
            return [0.0; 4];
        }

        let [w, h] = self.extent;
        let u = (px - x) / width * w as f32;
        let v = (py - y) / height * h as f32;
        if self.meta.sampling_flags() & GlyphMaskMeta::SAMPLING_NEAREST != 0 {
            let index = ((v as i32).min(h - 1) * w + (u as i32).min(w - 1)) as usize;
            let alpha = match &self.samples {
                Samples::Alpha(data) => data[index],
                Samples::Color(data) if tint_color_glyphs => data[index][3],
                Samples::Color(data) => {
                    let [r, g, b, a] = data[index];
                    let linear = &*SRGB8_TO_LINEAR;
                    return scale(
                        [
                            linear[r as usize],
                            linear[g as usize],
                            linear[b as usize],
                            f32::from(a) / 255.0,
                        ],
                        color.a,
                    );
                }
                Samples::Distance(_) | Samples::Mtsdf(_) => unreachable!(),
            };
            return premultiply(color.modulate_alpha(f32::from(alpha) / 255.0));
        }
        if self.meta.exact_texel()
            && let Samples::Alpha(data) = &self.samples
        {
            let index = (v as i32).min(h - 1) * w + (u as i32).min(w - 1);
            let mask = f32::from(data[index as usize]) / 255.0;
            return premultiply(color.modulate_alpha(coverage.apply(mask, self.meta.strength())));
        }

        // Sample texel centers and treat out-of-range taps as transparent, like the atlas gutter.
        let texel_x = u - 0.5;
        let texel_y = v - 0.5;
        let (x0, y0) = (texel_x.floor(), texel_y.floor());
        let (tx, ty) = (texel_x - x0, texel_y - y0);
        let (x0, y0) = (x0 as i32, y0 as i32);
        let index =
            |(x, y)| ((0..w).contains(&x) && (0..h).contains(&y)).then(|| (y * w + x) as usize);
        let taps = [(x0, y0), (x0 + 1, y0), (x0, y0 + 1), (x0 + 1, y0 + 1)].map(index);
        let alpha = match &self.samples {
            Samples::Alpha(data) => taps.map(|i| i.map_or(0, |i| data[i])),
            Samples::Color(data) if tint_color_glyphs => taps.map(|i| i.map_or(0, |i| data[i][3])),
            Samples::Color(data) => {
                let linear = &*SRGB8_TO_LINEAR;
                let [tl, tr, bl, br] = taps.map(|i| {
                    i.map_or([0.0; 4], |i| {
                        let [r, g, b, a] = data[i];
                        [
                            linear[r as usize],
                            linear[g as usize],
                            linear[b as usize],
                            f32::from(a) / 255.0,
                        ]
                    })
                });
                return scale(lerp(lerp(tl, tr, tx), lerp(bl, br, tx), ty), color.a);
            }
            Samples::Distance(_) | Samples::Mtsdf(_) => {
                unreachable!("distance masks use the pixel footprint")
            }
        };
        let [tl, tr, bl, br] = alpha.map(|a| f32::from(a) / 255.0);
        let top = tl + (tr - tl) * tx;
        let bottom = bl + (br - bl) * tx;
        let mask = top + (bottom - top) * ty;
        let alpha = if self.meta.kind() == GlyphMaskKind::MonochromeText {
            coverage.apply(mask, self.meta.strength())
        } else {
            mask
        };
        premultiply(color.modulate_alpha(alpha))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_render::{ColorTransfer, glyph::GammaParams};

    #[test]
    fn sharp_corner_interpolates_channels_before_guarded_median() {
        assert_eq!(mtsdf_field([0.75, 1.0, 0.0, 0.5]), 0.75);
        assert_eq!(mtsdf_field([0.75, 1.0, 0.0, 0.49]), 0.49);
        let mut mask = PlacedMask {
            bounds: Rect::new(0.0, 0.0, 2.0, 2.0),
            hint_independent: false,
            extent: [2, 2],
            // Each texel has a low median, but the two edge colors cross
            // above the threshold at the center of the four taps.
            samples: Samples::Mtsdf(Arc::from([
                [220, 90, 0, 110],
                [80, 210, 0, 110],
                [210, 80, 0, 110],
                [90, 220, 0, 110],
            ])),
            meta: GlyphMaskMeta::new(GlyphMaskKind::MonochromeText, 0, false),
        };
        let sample = |mask: &PlacedMask| {
            mask.sample_distance(
                [1.0, 1.0],
                [[1.0, 0.0], [0.0, 1.0]],
                [0, 0],
                Color::WHITE,
                GlyphCoverage::new(Color::WHITE, GammaParams::default(), ColorTransfer::Linear),
            )
            .unwrap()[3]
        };
        assert_eq!(mask.sample_bytes(), 16);
        // The center median is 150 and the peer medians are 85 and 150.
        let expected = (150.0 - 128.0) / 65.0 + 0.5;
        assert!((sample(&mask) - expected).abs() < 1e-6);
        mask.samples = Samples::Distance(Arc::from([110; 4]));
        assert_eq!(sample(&mask), 0.0);
        mask.samples = Samples::Mtsdf(Arc::from([[255, 255, 0, 110]; 4]));
        assert_eq!(sample(&mask), 0.0);
    }

    #[test]
    fn snapped_monochrome_masks_fetch_the_containing_texel() {
        use fret_render::{Affine2d, GlyphKey, PositionedGlyph, raster::GlyphRaster};

        let image = RasterImage::from_pixels(
            RasterContent::Mask,
            fret_render::raster::RasterPlacement {
                width: 2,
                height: 1,
                ..Default::default()
            },
            vec![255, 0],
        )
        .unwrap();
        let mask = PlacedMask::from_image(&image, Rect::new(0.0, 0.0, 2.0, 1.0));
        let glyph = PositionedGlyph {
            key: GlyphKey {
                size_px_q4: 12 * 16,
                ..GlyphKey::default()
            },
            x: 0.0,
            y: 0.0,
        };
        let raster = GlyphRaster::screen(1.0, Affine2d::IDENTITY).unwrap();
        let sample = |raster: GlyphRaster| {
            let mask = mask
                .clone()
                .place_glyph(raster.placement(glyph, 0.0).unwrap())
                .unwrap();
            let coverage =
                GlyphCoverage::new(Color::WHITE, GammaParams::default(), ColorTransfer::Linear);
            mask.sample([0.75, 0.5], Color::WHITE, false, coverage)
        };
        assert_eq!(sample(raster), [1.0; 4]);
        assert_eq!(sample(raster.with_snap(false)), [0.75; 4]);
    }

    #[test]
    fn color_texels_interpolate_in_premultiplied_linear_light() {
        let image = RasterImage::from_pixels(
            RasterContent::Color,
            fret_render::raster::RasterPlacement {
                width: 2,
                height: 1,
                ..Default::default()
            },
            vec![188, 0, 0, 128, 0, 0, 0, 0],
        )
        .unwrap();
        let mask = PlacedMask::from_image(&image, Rect::new(0.0, 0.0, 2.0, 1.0));
        let coverage =
            GlyphCoverage::new(Color::WHITE, GammaParams::default(), ColorTransfer::Linear);
        let sample = |x| mask.sample([x, 0.5], Color::WHITE, false, coverage);
        let [r, g, b, a] = sample(1.0);
        assert_eq!([g, b, a], [0.0, 0.0, 64.0 / 255.0]);
        assert!((r - a).abs() < 0.002);
        assert_eq!(sample(0.0), [r, g, b, a]);
        assert_eq!(sample(2.0), [0.0; 4]);
    }

    #[test]
    fn alpha_spans_match_every_scalar_mask_value_and_reject_non_unit_mappings() {
        use crate::{
            geometry::{PixelRect, Space},
            pixel::{pixel16, rgba8, src_over},
            span::{GlyphLut, GlyphLut16, glyph_row, glyph_row_u16},
        };
        use fret_render::{Affine2d, SnapMode};
        let mut lut = GlyphLut::default();
        let mut lut16 = GlyphLut16::default();
        let mut mask = PlacedMask {
            bounds: Rect::new(0.0, 0.0, 16.0, 16.0),
            hint_independent: false,
            extent: [16; 2],
            samples: Samples::Alpha((0..=255).collect::<Vec<_>>().into()),
            meta: GlyphMaskMeta::new(GlyphMaskKind::MonochromeText, 14 * 16, true),
        };
        let pixels = PixelRect::from_edges([[3, 5], [19, 21]]);
        let world = Affine2d::from_cols([1.0, 0.0], [0.0, 1.0], [3.0, 5.0]);
        let space = Space::new(world, 1.0, SnapMode::Pixel).unwrap();
        let dst = [0.1, 0.2, 0.3, 0.55];
        for transfer in [ColorTransfer::Linear, ColorTransfer::Srgb] {
            for gamma in [GammaParams::default(), GammaParams::MACOS_LINUX] {
                for size in [14, 23, 40] {
                    mask.meta = GlyphMaskMeta::new(GlyphMaskKind::MonochromeText, size * 16, true);
                    let rows = mask.alpha_rows(space, 1.0, pixels).unwrap();
                    for color in [Color::WHITE, Color::from_srgb8(83, 130, 197, 173)] {
                        let coverage = GlyphCoverage::new(color, gamma, transfer);
                        let table = lut.get(
                            color,
                            rows.strength,
                            (gamma, transfer),
                            coverage,
                            std::convert::identity,
                        );
                        let table16 =
                            lut16.get(color, rows.strength, (gamma, transfer), coverage, pixel16);
                        for (y, row) in rows.data.chunks(rows.stride).enumerate() {
                            let mut actual = [dst; 16];
                            glyph_row(&mut actual, row, table);
                            let mut fixed = [pixel16(dst); 16];
                            glyph_row_u16(&mut fixed, row, table16);
                            for (x, &value) in actual.iter().enumerate() {
                                let encoded = rgba8(fixed[x].map(|v| f32::from(v) / 65535.0));
                                assert!(
                                    encoded
                                        .into_iter()
                                        .zip(rgba8(value))
                                        .all(|(a, b)| a.abs_diff(b) <= 1)
                                );
                                let point = [x as f32 + 0.5, y as f32 + 0.5];
                                assert_eq!(
                                    value,
                                    src_over(mask.sample(point, color, false, coverage), dst)
                                );
                            }
                        }
                    }
                }
            }
        }
        assert!(mask.alpha_rows(space, 2.0, pixels).is_none());
        mask.meta = mask
            .meta
            .with_sampling_flags(GlyphMaskMeta::SAMPLING_NEAREST);
        assert!(mask.alpha_rows(space, 1.0, pixels).is_none());
    }
}
