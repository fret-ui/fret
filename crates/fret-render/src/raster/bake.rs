//! Versioned inputs and borrowed output for in-memory and offline glyph baking.

use super::{GLYPH_DISTANCE_SPREAD, MAX_MASK_EXTENT};
use crate::Rect;

/// Why a vector distance bake could not be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MtsdfFallbackReason {
    /// Distance sampling exceeded the work budget.
    SampleBudget,
    /// Outline preparation exceeded the work budget.
    PrepBudget,
    /// The outline is empty, malformed or unsupported.
    Geometry,
    /// A stroke needs coverage rasterization.
    Stroke,
    /// Synthetic weight needs coverage rasterization.
    Synthesis,
    /// A color graph or bitmap strike is available.
    ColorOrBitmap,
    /// The padded field exceeds the tile extent.
    ExtentLimit,
}

/// Saturating aggregate counters with no glyph or font identifiers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct MtsdfFallbackCounts {
    /// Distance sampling exceeded the work budget.
    pub sample_budget: u64,
    /// Outline preparation exceeded the work budget.
    pub prep_budget: u64,
    /// The outline is empty, malformed or unsupported.
    pub geometry: u64,
    /// A stroke needs coverage rasterization.
    pub stroke: u64,
    /// Synthetic weight needs coverage rasterization.
    pub synthesis: u64,
    /// A color graph or bitmap strike is available.
    pub color_or_bitmap: u64,
    /// The padded field exceeds the tile extent.
    pub extent_limit: u64,
}

impl MtsdfFallbackCounts {
    /// Counts a single vector fallback.
    pub fn record(&mut self, reason: MtsdfFallbackReason) {
        let count = match reason {
            MtsdfFallbackReason::SampleBudget => &mut self.sample_budget,
            MtsdfFallbackReason::PrepBudget => &mut self.prep_budget,
            MtsdfFallbackReason::Geometry => &mut self.geometry,
            MtsdfFallbackReason::Stroke => &mut self.stroke,
            MtsdfFallbackReason::Synthesis => &mut self.synthesis,
            MtsdfFallbackReason::ColorOrBitmap => &mut self.color_or_bitmap,
            MtsdfFallbackReason::ExtentLimit => &mut self.extent_limit,
        };
        *count = count.saturating_add(1);
    }

    /// Sum across reasons, saturated at the counter limit.
    pub fn total(&self) -> u64 {
        let Self {
            sample_budget,
            prep_budget,
            geometry,
            stroke,
            synthesis,
            color_or_bitmap,
            extent_limit,
        } = *self;
        [
            sample_budget,
            prep_budget,
            geometry,
            stroke,
            synthesis,
            color_or_bitmap,
            extent_limit,
        ]
        .into_iter()
        .fold(0, u64::saturating_add)
    }
}

/// Revision of the raster algorithm and its serialized recipe semantics.
pub const GLYPH_BAKE_RECIPE_VERSION: u16 = 1;

/// Requested or achieved glyph representation, independent of pixel storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BakedGlyphRepresentation {
    /// Outline or bitmap coverage, including native color.
    Coverage,
    /// Euclidean signed distance from coverage.
    Sdf,
    /// Edge-colored RGB with true distance in alpha.
    Mtsdf,
}

/// Row-major, tightly packed storage of a baked tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BakedPixelEncoding {
    /// Linear mask.
    CoverageR8,
    /// sRGB-encoded premultiplied color with linear alpha.
    ColorRgba8,
    /// Single-channel distance.
    SdfR8,
    /// Four linear distance channels. EDT fallback replicates SDF into all four.
    MtsdfRgba8,
}

/// Cache key inputs in addition to the font instance and glyph index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GlyphBakeRecipe {
    algorithm_version: u16,
    representation: BakedGlyphRepresentation,
    size_px_q4: u16,
    spread_texels: u8,
    subpixel_x: u8,
    hint_mode: bool,
    nearest_bitmap: bool,
    stroke_q4: u16,
    max_extent: u16,
}

impl Default for GlyphBakeRecipe {
    fn default() -> Self {
        Self::new(BakedGlyphRepresentation::Coverage, 48 * 16)
    }
}

impl GlyphBakeRecipe {
    /// An unhinted fill at the given size with standard distance padding.
    pub const fn new(representation: BakedGlyphRepresentation, size_px_q4: u16) -> Self {
        Self {
            algorithm_version: GLYPH_BAKE_RECIPE_VERSION,
            representation,
            size_px_q4,
            spread_texels: GLYPH_DISTANCE_SPREAD as u8,
            subpixel_x: 0,
            hint_mode: false,
            nearest_bitmap: false,
            stroke_q4: 0,
            max_extent: MAX_MASK_EXTENT as u16,
        }
    }

    /// Canonical cache key for online rendering and offline cooking. Coverage
    /// ignores distance padding, so its key always uses the default spread.
    #[must_use]
    pub const fn canonical(mut self) -> Self {
        let default = GLYPH_DISTANCE_SPREAD as u8;
        self.spread_texels = match self.representation {
            BakedGlyphRepresentation::Coverage => default,
            _ if self.spread_texels < default => default,
            _ if self.spread_texels > 16 => 16,
            _ => self.spread_texels,
        };
        self
    }

    /// Raster algorithm revision.
    pub const fn algorithm_version(self) -> u16 {
        self.algorithm_version
    }
    /// Preferred representation.
    pub const fn representation(self) -> BakedGlyphRepresentation {
        self.representation
    }
    /// Preferred representation.
    #[must_use]
    pub fn with_representation(mut self, value: BakedGlyphRepresentation) -> Self {
        self.representation = value;
        self
    }
    /// Nominal size in sixteenths of a pixel.
    pub const fn size_px_q4(self) -> u16 {
        self.size_px_q4
    }
    /// Nominal size in sixteenths of a pixel.
    #[must_use]
    pub fn with_size_px_q4(mut self, value: u16) -> Self {
        self.size_px_q4 = value;
        self
    }
    /// Distance padding per side in texels, clamped to 6 through 16.
    pub const fn spread_texels(self) -> u8 {
        self.spread_texels
    }
    /// Distance padding per side in texels, clamped to 6 through 16.
    #[must_use]
    pub fn with_spread_texels(mut self, value: u8) -> Self {
        self.spread_texels = value.clamp(GLYPH_DISTANCE_SPREAD as u8, 16);
        self
    }
    /// Horizontal offset in quarter pixels, clamped to 0 through 3.
    pub const fn subpixel_x(self) -> u8 {
        self.subpixel_x
    }
    /// Horizontal offset in quarter pixels, clamped to 0 through 3.
    #[must_use]
    pub fn with_subpixel_x(mut self, value: u8) -> Self {
        self.subpixel_x = value.min(3);
        self
    }
    /// Vertical hinting for coverage.
    pub const fn hint_mode(self) -> bool {
        self.hint_mode
    }
    /// Vertical hinting for coverage.
    #[must_use]
    pub fn with_hint_mode(mut self, value: bool) -> Self {
        self.hint_mode = value;
        self
    }
    /// Whether embedded bitmap strikes resample with nearest-neighbor instead of Mitchell filtering.
    pub const fn nearest_bitmap(self) -> bool {
        self.nearest_bitmap
    }
    /// Selects nearest-neighbor resampling for embedded bitmap strikes (used by `PixelCrisp`).
    #[must_use]
    pub const fn with_nearest_bitmap(mut self, value: bool) -> Self {
        self.nearest_bitmap = value;
        self
    }
    /// Full stroke width in sixteenths of a pixel.
    pub const fn stroke_q4(self) -> u16 {
        self.stroke_q4
    }
    /// Full stroke width in sixteenths of a pixel.
    #[must_use]
    pub fn with_stroke_q4(mut self, value: u16) -> Self {
        self.stroke_q4 = value;
        self
    }
    /// Tile extent including distance padding, excluding any atlas border.
    pub const fn max_extent(self) -> u16 {
        self.max_extent
    }
    /// Tile extent including distance padding, excluding any atlas border.
    #[must_use]
    pub fn with_max_extent(mut self, value: u16) -> Self {
        self.max_extent = value;
        self
    }
}

/// A tile borrowed until the next use of its rasterizer. Placement stays at requested
/// scale even when the stored pixel dimensions were reduced to fit the atlas.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct BakedGlyph<'a> {
    /// Actual algorithm, including single-distance fallback.
    pub actual_representation: BakedGlyphRepresentation,
    /// Physical channel layout for uploads.
    pub encoding: BakedPixelEncoding,
    /// Number of stored columns.
    pub width: u32,
    /// Number of stored rows.
    pub height: u32,
    /// Horizontal distance from the pen in requested pixels.
    pub left: f32,
    /// Distance above the baseline in requested pixels.
    pub top: f32,
    /// Pen-relative bounds including padding before pixel reduction.
    pub bounds: Rect,
    /// Whether the tile can be reused across hint modes.
    pub hint_independent: bool,
    /// Distance range in texels on each side of the contour, zero for coverage.
    pub distance_spread: u8,
    /// Tightly packed rows from top to bottom.
    pub pixels: &'a [u8],
    /// Reason for leaving the vector path, if requested.
    pub fallback_reason: Option<MtsdfFallbackReason>,
}

#[cfg(test)]
mod tests {
    use super::MtsdfFallbackReason as Reason;
    use super::*;
    use crate::{
        FontScope, FontSource, GlyphKey,
        raster::{GlyphRasterizer, GlyphVariant, RasterImage},
    };
    use skrifa::{FontRef, MetadataProvider};

    #[test]
    fn baked_copy_rejects_invalid_layouts_atomically_and_reuses_storage() {
        let mut baker = GlyphRasterizer::default();
        let mut tile = baker
            .bake_glyph(&source(), glyph_id('A'), GlyphBakeRecipe::default())
            .unwrap()
            .unwrap();
        let mut image = RasterImage::from_pixels(
            crate::raster::RasterContent::Color,
            crate::raster::RasterPlacement {
                width: tile.width,
                height: tile.height,
                left: 17,
                top: 3,
            },
            vec![42; tile.pixels.len() * 4],
        )
        .unwrap();
        let original = image.placement();
        let buffer = image.data().as_ptr();
        let pixels = tile.pixels;
        for (encoding, bytes) in [
            (BakedPixelEncoding::CoverageR8, &pixels[1..]),
            (BakedPixelEncoding::ColorRgba8, pixels),
            (BakedPixelEncoding::SdfR8, pixels),
        ] {
            tile.encoding = encoding;
            tile.pixels = bytes;
            assert!(image.copy_baked_pixels(&tile).is_none());
            assert_eq!(image.placement(), original);
            assert_eq!(image.content(), crate::raster::RasterContent::Color);
            assert_eq!(image.data().len(), pixels.len() * 4);
            assert!(image.data().iter().all(|&byte| byte == 42));
        }
        tile.encoding = BakedPixelEncoding::CoverageR8;
        image.copy_baked_pixels(&tile).unwrap();
        assert_eq!(image.data(), pixels);
        assert_eq!(image.data().as_ptr(), buffer);
    }

    fn source() -> FontSource<'static> {
        FontSource {
            data: font_test_data::TINOS_SUBSET,
            index: 0,
            normalized_coords: &[],
            embolden: false,
            skew_degrees: None,
        }
    }

    fn glyph_id(ch: char) -> u16 {
        FontRef::from_index(source().data, 0)
            .unwrap()
            .charmap()
            .map(ch)
            .unwrap()
            .to_u32() as u16
    }

    #[test]
    fn canonical_recipe_only_discards_irrelevant_distance_settings() {
        use BakedGlyphRepresentation::*;
        for representation in [Coverage, Sdf, Mtsdf] {
            for spread_texels in [0, 5, 6, 12, 16, 255] {
                let recipe = GlyphBakeRecipe {
                    spread_texels,
                    ..GlyphBakeRecipe::new(representation, 21 * 16).with_stroke_q4(7)
                };
                let canonical = recipe.canonical();
                assert_eq!(
                    canonical,
                    recipe.with_spread_texels(if representation == Coverage {
                        6
                    } else {
                        spread_texels.clamp(6, 16)
                    })
                );
                assert_eq!(canonical.canonical(), canonical);
            }
        }
    }

    #[test]
    fn bake_and_probe_distinguish_invalid_faces_empty_and_clipped_ink() {
        use crate::raster::InvalidFontError;
        let mut raster = GlyphRasterizer::default();
        let recipe = GlyphBakeRecipe::default();
        let visible = Rect::new(-50., -50., 100., 100.);
        let id = glyph_id('A');
        for font in [
            FontSource {
                data: b"bad",
                ..source()
            },
            FontSource {
                index: 1,
                ..source()
            },
        ] {
            assert_eq!(
                raster.bake_glyph(&font, id, recipe).unwrap_err(),
                InvalidFontError
            );
            let key = crate::FontInstanceKey::from_font_source(&font);
            assert_eq!(
                raster
                    .bake_glyph_with_key(&font, key, id, recipe)
                    .unwrap_err(),
                InvalidFontError
            );
            assert_eq!(
                raster.ink_may_reach_clip(&font, id, recipe, visible),
                Err(InvalidFontError)
            );
        }
        let space = glyph_id(' ');
        assert!(
            raster
                .bake_glyph(&source(), space, recipe)
                .unwrap()
                .is_none()
        );
        assert!(
            !raster
                .ink_may_reach_clip(&source(), space, recipe, visible)
                .unwrap()
        );
        assert!(
            raster
                .ink_may_reach_clip(&source(), id, recipe, visible)
                .unwrap()
        );
        let far = Rect::new(500., 500., 10., 10.);
        assert!(
            !raster
                .ink_may_reach_clip(&source(), id, recipe, far)
                .unwrap()
        );
        assert!(
            raster
                .ink_may_reach_clip(&source(), id, recipe.with_hint_mode(true), far)
                .unwrap()
        );
    }

    #[test]
    fn bake_recipes_match_legacy_pixels_and_placement() {
        use crate::raster::{
            BakedGlyphRepresentation::*, BakedPixelEncoding::*, GlyphBakeRecipe,
            GlyphDistanceField, MAX_MASK_EXTENT,
        };
        let mut legacy = GlyphRasterizer::default();
        let mut baker = GlyphRasterizer::default();
        let mut image = RasterImage::new();
        let mut field = GlyphDistanceField::default();
        let source = source();
        let key = crate::FontInstanceKey::from_font_source(&source);
        let variant = GlyphVariant {
            glyph: GlyphKey {
                font_id: 0,
                glyph_id: glyph_id('B'),
                size_px_q4: 48 * 16,
            },
            stroke_q4: 0,
            subpixel_x: 1,
            hint_mode: false,
        };
        let id = variant.glyph.glyph_id;
        for (mode, encoding) in [(Coverage, CoverageR8), (Sdf, SdfR8), (Mtsdf, MtsdfRgba8)] {
            let recipe = GlyphBakeRecipe::new(mode, variant.glyph.size_px_q4)
                .with_subpixel_x(variant.subpixel_x);
            assert_eq!(recipe.spread_texels(), 6);
            assert_eq!(recipe.algorithm_version(), 1);
            let mut scaler = legacy
                .scale(FontScope::new(1, 1), source, variant, MAX_MASK_EXTENT)
                .unwrap();
            let bounds = if mode == Mtsdf {
                scaler
                    .rasterize_mtsdf(GLYPH_DISTANCE_SPREAD, MAX_MASK_EXTENT, &mut image)
                    .unwrap()
                    .bounds
            } else {
                let bitmap = scaler.render_into(&mut image).unwrap();
                if mode == Sdf {
                    field
                        .encode(&mut image, bitmap.bounds, MAX_MASK_EXTENT, false)
                        .unwrap()
                } else {
                    bitmap.bounds
                }
            };
            let tile = baker.bake_glyph(&source, id, recipe).unwrap().unwrap();
            assert_eq!(tile.actual_representation, mode);
            assert_eq!(tile.encoding, encoding);
            assert_eq!(tile.fallback_reason, None);
            assert_eq!(
                (tile.width, tile.height),
                (image.placement.width, image.placement.height)
            );
            assert_eq!(tile.bounds, bounds);
            assert_eq!((tile.left, tile.top), (bounds.x, -bounds.y));
            assert_eq!(tile.pixels, image.data);
            assert_eq!(
                baker
                    .bake_glyph_with_key(&source, key, id, recipe)
                    .unwrap()
                    .unwrap()
                    .pixels,
                image.data
            );
        }
    }

    #[cfg(feature = "raster-png")]
    #[test]
    fn distance_requests_preserve_color_pixels_and_subpixel_bitmap_bounds() {
        let source = FontSource {
            data: font_test_data::CBDT,
            ..source()
        };
        let id = FontRef::new(source.data)
            .unwrap()
            .charmap()
            .map('\u{1f600}')
            .unwrap()
            .to_u32() as u16;
        let mut baker = GlyphRasterizer::default();
        let recipe =
            GlyphBakeRecipe::new(BakedGlyphRepresentation::Mtsdf, 24 * 16).with_subpixel_x(1);
        let result = baker.bake_glyph(&source, id, recipe).unwrap().unwrap();
        assert_eq!(
            result.actual_representation,
            BakedGlyphRepresentation::Coverage
        );
        assert_eq!(result.encoding, BakedPixelEncoding::ColorRgba8);
        assert_eq!(result.fallback_reason, Some(Reason::ColorOrBitmap));
        assert_eq!(
            result.pixels.len(),
            (result.width * result.height * 4) as usize
        );
        let (pixels, bounds) = (result.pixels.to_vec(), result.bounds);
        let coverage = baker
            .bake_glyph(
                &source,
                id,
                recipe.with_representation(BakedGlyphRepresentation::Coverage),
            )
            .unwrap()
            .unwrap();
        assert_eq!(coverage.pixels, pixels);
        assert_eq!(coverage.bounds, bounds);
        assert!(coverage.hint_independent);
        assert_eq!(coverage.left.rem_euclid(1.0), 0.25);
    }

    #[test]
    fn fallback_counts_saturate_per_reason_and_in_total() {
        let mut counts = MtsdfFallbackCounts::default();
        for reason in [
            Reason::SampleBudget,
            Reason::PrepBudget,
            Reason::Geometry,
            Reason::Stroke,
            Reason::Synthesis,
            Reason::ColorOrBitmap,
            Reason::ExtentLimit,
        ] {
            counts.record(reason);
        }
        assert_eq!(counts.total(), 7);
        counts.sample_budget = u64::MAX;
        counts.record(Reason::SampleBudget);
        assert_eq!(counts.sample_budget, u64::MAX);
        assert_eq!(counts.total(), u64::MAX);
    }

    #[test]
    fn bake_spread_fit_fallback_and_telemetry_are_consistent() {
        use crate::raster::{
            BakedGlyphRepresentation::*, BakedPixelEncoding::*, GlyphBakeRecipe,
            MtsdfFallbackCounts,
        };
        let mut baker = GlyphRasterizer::default();
        let id = glyph_id('A');
        let recipe = GlyphBakeRecipe::new(Mtsdf, 48 * 16);
        let mut counts = MtsdfFallbackCounts::default();
        for (font, recipe, reason, mode, encoding) in [
            (
                source(),
                recipe.with_stroke_q4(16),
                Reason::Stroke,
                Sdf,
                MtsdfRgba8,
            ),
            (
                FontSource {
                    embolden: true,
                    ..source()
                },
                recipe,
                Reason::Synthesis,
                Sdf,
                MtsdfRgba8,
            ),
            (
                source(),
                recipe.with_max_extent(20),
                Reason::ExtentLimit,
                Sdf,
                MtsdfRgba8,
            ),
            (
                source(),
                recipe.with_max_extent(12),
                Reason::ExtentLimit,
                Coverage,
                CoverageR8,
            ),
        ] {
            let result = baker.bake_glyph(&font, id, recipe).unwrap().unwrap();
            assert_eq!(result.fallback_reason, Some(reason));
            assert_eq!(
                (result.actual_representation, result.encoding),
                (mode, encoding)
            );
            assert!(result.width.max(result.height) <= u32::from(recipe.max_extent()));
            counts.record(reason);
            if mode == Sdf {
                let pixels = result.pixels.to_vec();
                let sdf = baker
                    .bake_glyph(&font, id, recipe.with_representation(Sdf))
                    .unwrap()
                    .unwrap();
                assert_eq!(pixels.len(), 4 * sdf.pixels.len());
                for (rgba, &v) in pixels.as_chunks::<4>().0.iter().zip(sdf.pixels) {
                    assert_eq!(*rgba, [v; 4]);
                }
            }
        }
        assert_eq!(
            (
                counts.stroke,
                counts.synthesis,
                counts.extent_limit,
                counts.total()
            ),
            (1, 1, 2, 4)
        );
        for mode in [Sdf, Mtsdf] {
            let base = recipe.with_representation(mode);
            let tile = baker
                .bake_glyph(&source(), id, base.with_spread_texels(0))
                .unwrap()
                .unwrap();
            let dims = (tile.width, tile.height);
            let large = baker
                .bake_glyph(&source(), id, base.with_spread_texels(255))
                .unwrap()
                .unwrap();
            assert_eq!(large.distance_spread, 16);
            assert_eq!((large.width, large.height), (dims.0 + 20, dims.1 + 20));
            assert_eq!(large.fallback_reason, None);
        }
        assert!(
            baker
                .bake_glyph(&source(), id, recipe.with_size_px_q4(0))
                .unwrap()
                .is_none()
        );
        assert!(
            baker
                .bake_glyph(&source(), id, recipe.with_max_extent(0))
                .unwrap()
                .is_none()
        );
        let bitmap = FontSource {
            data: font_test_data::EMBEDDED_BITMAPS,
            ..source()
        };
        let tile = baker
            .bake_glyph(&bitmap, 1, recipe.with_size_px_q4(7 * 16))
            .unwrap()
            .unwrap();
        assert_eq!(tile.fallback_reason, Some(Reason::ColorOrBitmap));
        assert_eq!(tile.actual_representation, Coverage);
        assert_eq!(tile.distance_spread, 0);
    }
}
