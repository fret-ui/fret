use std::fmt;

use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, NormalizedCoord, Size},
    outline::{DrawSettings, Hinting},
};
use smallvec::SmallVec;
use zeno::{Angle, Cap, Fill, Join, Scratch, Stroke, Style, Transform, Vector};

use crate::{FontScope, FontSource, GlyphKey, Rect, font::EMBOLDEN_STRENGTH_EM};

use super::{
    BakedGlyph, BakedGlyphRepresentation as Representation, BakedPixelEncoding as Encoding,
    GlyphBakeRecipe, GlyphDistanceField, GlyphVariant, MtsdfFallbackReason as Reason,
    RasterContent, RasterImage, bitmap, colr, fit_image,
    hinting::{HintFont, VerticalHinter},
    msdf,
};

/// The supplied bytes or collection index do not identify a readable font face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidFontError;

impl fmt::Display for InvalidFontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid font data or face index")
    }
}

impl std::error::Error for InvalidFontError {}

fn read_face(source: FontSource<'_>) -> Result<FontRef<'_>, InvalidFontError> {
    FontRef::from_index(source.data, source.index).map_err(|_| InvalidFontError)
}

impl GlyphBakeRecipe {
    fn variant(self, glyph_id: u16) -> GlyphVariant {
        GlyphVariant {
            glyph: GlyphKey {
                font_id: 0,
                glyph_id,
                size_px_q4: self.size_px_q4(),
            },
            hint_mode: self.hint_mode(),
            stroke_q4: self.stroke_q4(),
            subpixel_x: self.subpixel_x(),
        }
    }
}

/// Shared monochrome and color rasterizer for the CPU mask cache and GPU atlas.
#[derive(Default)]
pub struct GlyphRasterizer {
    vertical: VerticalHinter,
    mask: Scratch,
    image: RasterImage,
    distance: GlyphDistanceField,
    coords: SmallVec<[NormalizedCoord; 4]>,
    draw_memory: Vec<u8>,
    mtsdf: msdf::Rasterizer,
    bitmap: bitmap::Decoder,
    scope: Option<FontScope>,
    epoch: u64,
}

impl fmt::Debug for GlyphRasterizer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GlyphRasterizer")
            .finish_non_exhaustive()
    }
}

impl GlyphRasterizer {
    /// Whether this glyph has a COLR paint graph or a color bitmap strike.
    pub fn has_color_source(source: FontSource<'_>, glyph: GlyphKey) -> bool {
        let size = Size::new(f32::from(glyph.size_px_q4) / 16.0);
        let id = GlyphId::from(glyph.glyph_id);
        FontRef::from_index(source.data, source.index).is_ok_and(|font| {
            font.color_glyphs().get(id).is_some()
                || bitmap::color_strikes(&font, size, id).next().is_some()
        })
    }

    /// Returns the native `ppem_y` of the best matching embedded bitmap strike for this glyph
    /// when rasterization would select a bitmap strike over vector outlines.
    pub fn nearest_bitmap_strike_ppem(
        source: FontSource<'_>,
        glyph_id: u16,
        requested_ppem: f32,
    ) -> Option<f32> {
        if !requested_ppem.is_finite() || requested_ppem <= 0.0 {
            return None;
        }
        let font = FontRef::from_index(source.data, source.index).ok()?;
        let id = GlyphId::from(glyph_id);
        if font.color_glyphs().get(id).is_some() {
            return None;
        }
        let size = Size::new(requested_ppem);
        if let Some(strike) = bitmap::color_strikes(&font, size, id).next() {
            return Some(strike.ppem_y);
        }
        if font.outline_glyphs().get(id).is_some() {
            return None;
        }
        bitmap::alpha_strikes(&font, size, id)
            .next()
            .map(|strike| strike.ppem_y)
    }

    /// Bakes a glyph with the same waterfall for CPU masks, atlas uploads and offline pages.
    /// Returns an error for an unreadable face and Ok(None) for an empty glyph
    /// or a request that cannot produce a tile (including zero-sized requests).
    pub fn bake_glyph<'a>(
        &'a mut self,
        source: &FontSource<'_>,
        glyph_id: u16,
        recipe: GlyphBakeRecipe,
    ) -> Result<Option<BakedGlyph<'a>>, InvalidFontError> {
        self.bake(source, glyph_id, recipe, None)
    }

    /// Like [Self::bake_glyph], using the corresponding precomputed key for the hint cache.
    pub fn bake_glyph_with_key<'a>(
        &'a mut self,
        source: &FontSource<'_>,
        key: crate::FontInstanceKey,
        glyph_id: u16,
        recipe: GlyphBakeRecipe,
    ) -> Result<Option<BakedGlyph<'a>>, InvalidFontError> {
        self.bake(source, glyph_id, recipe, Some(key))
    }

    fn bake<'a>(
        &'a mut self,
        source: &FontSource<'_>,
        glyph_id: u16,
        recipe: GlyphBakeRecipe,
        key: Option<crate::FontInstanceKey>,
    ) -> Result<Option<BakedGlyph<'a>>, InvalidFontError> {
        let font = read_face(*source)?;
        let recipe = recipe.canonical();
        let extent = u32::from(recipe.max_extent());
        let spread = u32::from(recipe.spread_texels());
        let key = key.or_else(|| {
            recipe
                .hint_mode()
                .then(|| crate::FontInstanceKey::from_font_source(source))
        });
        let variant = recipe.variant(glyph_id);
        // Lend the image to the legacy scaler and recover its capacity even on failure.
        let mut image = std::mem::take(&mut self.image);
        let mut fallback_reason = None;
        let bitmap = self
            .scale_inner(
                font,
                *source,
                variant,
                extent,
                key.map_or(HintFont::Local(0, 0), HintFont::Instance),
            )
            .and_then(|mut scaler| {
                scaler = scaler.with_nearest_bitmap(recipe.nearest_bitmap());
                if recipe.representation() == Representation::Mtsdf {
                    match scaler.rasterize_mtsdf_with_reason(spread, extent, &mut image) {
                        Ok(bitmap) => return Some(bitmap),
                        Err(reason) => fallback_reason = Some(reason),
                    }
                }
                scaler.render_into(&mut image)
            });
        self.image = image;
        let Some(bitmap) = bitmap else {
            return Ok(None);
        };
        let mut bounds = bitmap.bounds;
        let image = &mut self.image;
        let mtsdf = recipe.representation() == Representation::Mtsdf;
        let (actual_representation, encoding) = if mtsdf && fallback_reason.is_none() {
            (Representation::Mtsdf, Encoding::MtsdfRgba8)
        } else if bitmap.outline
            && recipe.representation() != Representation::Coverage
            && extent > 2 * spread
        {
            let Some(padded) = self
                .distance
                .encode_with_spread(image, bounds, extent, mtsdf, spread)
            else {
                return Ok(None);
            };
            bounds = padded;
            (
                Representation::Sdf,
                if mtsdf {
                    Encoding::MtsdfRgba8
                } else {
                    Encoding::SdfR8
                },
            )
        } else {
            fit_image(image, extent);
            (
                Representation::Coverage,
                if image.content == RasterContent::Color {
                    Encoding::ColorRgba8
                } else {
                    Encoding::CoverageR8
                },
            )
        };
        Ok(Some(BakedGlyph {
            actual_representation,
            encoding,
            width: image.placement.width,
            height: image.placement.height,
            left: bounds.x,
            top: -bounds.y,
            bounds,
            hint_independent: bitmap.hint_independent,
            distance_spread: if actual_representation == Representation::Coverage {
                0
            } else {
                recipe.spread_texels()
            },
            pixels: &image.data,
            fallback_reason,
        }))
    }

    /// Tests a pen-relative clip in requested pixels without allocating a tile or
    /// requiring a font scope. Uncertain ink bounds conservatively return true.
    pub fn ink_may_reach_clip(
        &mut self,
        source: &FontSource<'_>,
        glyph_id: u16,
        recipe: GlyphBakeRecipe,
        visible: Rect,
    ) -> Result<bool, InvalidFontError> {
        let font = read_face(*source)?;
        let scaled = self.scale_inner(
            font,
            *source,
            recipe.variant(glyph_id),
            u32::from(recipe.max_extent()),
            HintFont::Local(0, 0),
        );
        Ok(scaled.is_some_and(|mut glyph| {
            glyph.ink_may_reach_clip(|bounds| bounds.intersection(visible).is_some())
        }))
    }

    /// Starts a raster request. The font scope and local ID identify the face and its variation.
    pub fn scale<'a>(
        &'a mut self,
        scope: FontScope,
        source: FontSource<'a>,
        variant: GlyphVariant,
        limit: u32,
    ) -> Option<ScaledGlyph<'a>> {
        if self.scope != Some(scope) {
            self.epoch = self.epoch.wrapping_add(1);
            if self.epoch == 0 {
                self.vertical = VerticalHinter::default();
            }
            self.scope = Some(scope);
        }
        self.scale_inner(
            read_face(source).ok()?,
            source,
            variant,
            limit,
            HintFont::Local(self.epoch, variant.glyph.font_id),
        )
    }

    fn scale_inner<'a>(
        &'a mut self,
        font: FontRef<'a>,
        source: FontSource<'a>,
        variant: GlyphVariant,
        limit: u32,
        font_id: HintFont,
    ) -> Option<ScaledGlyph<'a>> {
        if variant.glyph.size_px_q4 == 0 || limit == 0 {
            return None;
        }
        self.coords.clear();
        self.coords.extend(
            source
                .normalized_coords
                .iter()
                .copied()
                .map(NormalizedCoord::from_bits),
        );
        let requested_size = f32::from(variant.glyph.size_px_q4) / 16.0;
        let size = requested_size.min(limit as f32);
        let restore_scale = requested_size / size;
        Some(ScaledGlyph {
            font,
            font_id,
            glyph: GlyphId::from(variant.glyph.glyph_id),
            hint_mode: variant.hint_mode,
            nearest_bitmap: false,
            size,
            restore_scale,
            rasterizer: self,
            skew: source.skew_degrees.map_or(Transform::IDENTITY, |skew| {
                Transform::skew(Angle::from_degrees(skew), Angle::ZERO)
            }),
            bold: if source.embolden {
                size * EMBOLDEN_STRENGTH_EM
            } else {
                0.0
            },
            stroke: f32::from(variant.stroke_q4) / (16.0 * restore_scale),
            offset: Vector::new(f32::from(variant.subpixel_x) * 0.25 / restore_scale, 0.0),
        })
    }
}

/// The raster for one glyph, before placement or budget-based mask reduction.
#[derive(Debug, Clone, Copy)]
pub struct GlyphBitmap {
    pub(crate) bounds: Rect,
    pub(crate) hint_independent: bool,
    pub(crate) outline: bool,
}

impl GlyphBitmap {
    /// Ink bounds relative to the raster pen, expressed at the requested raster size.
    pub const fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Whether this raster is reusable across outline hint modes.
    pub const fn hint_independent(&self) -> bool {
        self.hint_independent
    }

    /// Whether the image was rasterized from a vector outline.
    pub const fn outline(&self) -> bool {
        self.outline
    }
}

/// A font instance configured for one glyph mask request.
pub struct ScaledGlyph<'a> {
    font: FontRef<'a>,
    font_id: HintFont,
    glyph: GlyphId,
    hint_mode: bool,
    nearest_bitmap: bool,
    size: f32,
    restore_scale: f32,
    rasterizer: &'a mut GlyphRasterizer,
    skew: Transform,
    bold: f32,
    stroke: f32,
    offset: Vector,
}

impl fmt::Debug for ScaledGlyph<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ScaledGlyph")
            .field("glyph", &self.glyph)
            .finish_non_exhaustive()
    }
}

impl ScaledGlyph<'_> {
    /// Selects nearest-neighbor resampling instead of Mitchell filtering for embedded bitmap strikes.
    #[must_use]
    pub const fn with_nearest_bitmap(mut self, nearest: bool) -> Self {
        self.nearest_bitmap = nearest;
        self
    }

    /// Rasterizes an unhinted filled outline into linear RGBA8 distance texels.
    ///
    /// RGB encodes the edge-colored field and alpha encodes Euclidean distance.
    /// The image uses four-byte storage ([`RasterContent::Color`](super::RasterContent::Color)) and includes
    /// `spread` texels of padding on each side. Returns `None` for bitmap or color sources,
    /// synthetic weight, strokes, or outlines that exceed the raster limits.
    pub fn rasterize_mtsdf(
        &mut self,
        spread: u32,
        max_extent: u32,
        image: &mut RasterImage,
    ) -> Option<GlyphBitmap> {
        self.rasterize_mtsdf_with_reason(spread, max_extent, image)
            .ok()
    }

    /// As [Self::rasterize_mtsdf], reporting why the caller needs a fallback.
    pub fn rasterize_mtsdf_with_reason(
        &mut self,
        spread: u32,
        max_extent: u32,
        image: &mut RasterImage,
    ) -> Result<GlyphBitmap, Reason> {
        image.clear();
        if self.stroke != 0.0 {
            return Err(Reason::Stroke);
        }
        if self.bold != 0.0 {
            return Err(Reason::Synthesis);
        }
        if spread == 0 || max_extent <= spread.saturating_mul(2) {
            return Err(Reason::ExtentLimit);
        }
        let size = Size::new(self.size);
        if self.font.color_glyphs().get(self.glyph).is_some()
            || bitmap::color_strikes(&self.font, size, self.glyph)
                .next()
                .is_some()
        {
            return Err(Reason::ColorOrBitmap);
        }
        // A monochrome strike at another ppem must not disqualify a usable
        // outline. Match render_into, which prefers outlines to alpha strikes.
        let missing_outline = || {
            if bitmap::alpha_strikes(&self.font, size, self.glyph)
                .next()
                .is_some()
            {
                Reason::ColorOrBitmap
            } else {
                Reason::Geometry
            }
        };
        let glyph = self
            .font
            .outline_glyphs()
            .get(self.glyph)
            .ok_or_else(missing_outline)?;
        let path = &mut self.rasterizer.vertical.path;
        let memory = glyph.draw_memory_size(Hinting::None);
        if memory > msdf::MAX_DRAW_MEMORY {
            return Err(Reason::PrepBudget);
        }
        self.rasterizer.draw_memory.resize(memory, 0);
        let settings = DrawSettings::unhinted(size, LocationRef::new(&self.rasterizer.coords))
            .with_memory(Some(&mut self.rasterizer.draw_memory));
        if !path
            .draw_bounded(&glyph, settings, msdf::MAX_PATH_WORK)
            .ok_or(Reason::PrepBudget)?
            || path.work() == 0
        {
            return Err(missing_outline());
        }
        let transform = self.skew.then_translate(self.offset.x, self.offset.y);
        self.rasterizer
            .mtsdf
            .render(path, transform, spread, max_extent, image)?;
        self.result(image, true, true, false)
            .ok_or(Reason::Geometry)
    }

    /// Conservative clipping probe before allocating or rasterizing an atlas tile.
    pub fn ink_may_reach_clip(&mut self, mut visible: impl FnMut(Rect) -> bool) -> bool {
        if self.restore_scale != 1.0 {
            return true;
        }
        let size = Size::new(self.size);
        if self.stroke == 0.0
            && (self.font.color_glyphs().get(self.glyph).is_some()
                || bitmap::color_strikes(&self.font, size, self.glyph)
                    .next()
                    .is_some()
                || bitmap::alpha_strikes(&self.font, size, self.glyph)
                    .next()
                    .is_some())
        {
            return true;
        }
        let path = &mut self.rasterizer.vertical.path;
        let outlines = self.font.outline_glyphs();
        let Some(glyph) = outlines.get(self.glyph) else {
            return false;
        };
        let coords = LocationRef::new(&self.rasterizer.coords);
        let memory = &mut self.rasterizer.draw_memory;
        memory.resize(glyph.draw_memory_size(Hinting::None), 0);
        if !path.draw(
            &glyph,
            DrawSettings::unhinted(size, coords).with_memory(Some(memory)),
        ) {
            return self.hint_mode;
        }
        if self.bold > 0.0 {
            path.embolden(self.bold);
        }
        path.bounds(self.skew).is_some_and(|bounds| {
            // TrueType instructions can move ink beyond the unhinted outline.
            let outset = 2.0 + self.stroke * 0.5;
            self.hint_mode
                || visible(Rect::new(
                    bounds.min.x - outset,
                    -bounds.max.y - outset,
                    bounds.width() + 2.0 * outset,
                    bounds.height() + 2.0 * outset,
                ))
        })
    }

    /// Writes outline coverage, bitmap coverage, or a color image to reusable storage.
    pub fn render_into(&mut self, image: &mut RasterImage) -> Option<GlyphBitmap> {
        image.clear();
        let size = Size::new(self.size);
        let coords = LocationRef::new(&self.rasterizer.coords);
        if self.stroke == 0.0 {
            let color_transform = self.skew.then_translate(self.offset.x, self.offset.y);
            if colr::render(
                &self.font,
                self.glyph,
                self.size,
                coords,
                color_transform,
                image,
            )
            .is_some()
            {
                return self.result(image, false, true, false);
            }
            for strike in bitmap::color_strikes(&self.font, size, self.glyph) {
                if self
                    .rasterizer
                    .bitmap
                    .render(&self.font, &strike, self.size, self.nearest_bitmap, image)
                    .is_some()
                {
                    return self.result(image, false, true, true);
                }
            }
        }
        let outlines = self.font.outline_glyphs();
        let vertical = &mut self.rasterizer.vertical;
        let style = if self.stroke > 0.0 {
            let mut stroke = Stroke::new(self.stroke);
            stroke.join(Join::Round).cap(Cap::Round);
            Style::Stroke(stroke)
        } else {
            Style::Fill(Fill::NonZero)
        };
        let render_outline = |path: &mut super::outline::OutlinePath,
                              mask: &mut Scratch,
                              image: &mut RasterImage| {
            if self.bold > 0.0 {
                path.embolden(self.bold);
            }
            path.mask(mask, style, self.skew, self.offset, image)
        };
        let mask = &mut self.rasterizer.mask;
        if self.hint_mode
            && vertical.draw(&outlines, coords, self.font_id, self.size, self.glyph)
            && render_outline(&mut vertical.path, mask, image)
        {
            return self.result(image, true, false, false);
        }
        if let Some(glyph) = outlines.get(self.glyph) {
            let memory = &mut self.rasterizer.draw_memory;
            memory.resize(glyph.draw_memory_size(Hinting::None), 0);
            let settings = DrawSettings::unhinted(size, coords).with_memory(Some(memory));
            if vertical.path.draw(&glyph, settings)
                && render_outline(&mut vertical.path, mask, image)
            {
                return self.result(image, true, self.hint_mode, false);
            }
        }
        if self.stroke == 0.0 {
            for strike in bitmap::alpha_strikes(&self.font, size, self.glyph) {
                if self
                    .rasterizer
                    .bitmap
                    .render(&self.font, &strike, self.size, self.nearest_bitmap, image)
                    .is_some()
                {
                    return self.result(image, false, true, true);
                }
            }
        }
        None
    }

    fn result(
        &self,
        image: &RasterImage,
        outline: bool,
        hint_independent: bool,
        bitmap: bool,
    ) -> Option<GlyphBitmap> {
        let placement = image.placement;
        if placement.width == 0 || placement.height == 0 {
            return None;
        }
        let left = placement.left as f32 + if bitmap { self.offset.x } else { 0.0 };
        Some(GlyphBitmap {
            bounds: Rect::new(
                left * self.restore_scale,
                -(placement.top as f32) * self.restore_scale,
                placement.width as f32 * self.restore_scale,
                placement.height as f32 * self.restore_scale,
            ),
            hint_independent,
            outline,
        })
    }
}
