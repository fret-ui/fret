//! Public text preparation outside the render pass.
use super::{Matrix, RenderError, UiSurface, WgpuUiRenderer, snap};
use crate::{
    GlyphAtlasPressure, GlyphPriority,
    atlas::{ClippedInk, GlyphAtlas},
};
use fret_render::{
    FontInstanceKey, FontResolver, FontScope, FontSource, GlyphRunSource, PositionedGlyph,
    TextRenderMode,
};
use rustc_hash::FxHashMap;

#[derive(Clone, Copy)]
struct Face<'a> {
    source: Option<FontSource<'a>>,
    key: Option<FontInstanceKey>,
}
/// Resolve borrowed input before taking the public cache mutex. One face stays inline.
#[derive(Default)]
pub(super) struct Faces<'a> {
    first: Option<(u32, Face<'a>)>,
    others: FxHashMap<u32, Face<'a>>,
    last: Option<u32>,
}
impl<'a> Faces<'a> {
    pub fn add(&mut self, fonts: &'a dyn FontResolver, glyphs: &[PositionedGlyph], public: bool) {
        for glyph in glyphs {
            let id = glyph.key.font_id;
            if self.last.replace(id) == Some(id) {
                continue;
            }
            if self.first.is_some_and(|(first, _)| first == id) || self.others.contains_key(&id) {
                continue;
            }
            let face = Face {
                source: fonts.resolve_font(id),
                key: if public {
                    fonts.resolve_font_key(id)
                } else {
                    None
                },
            };
            if self.first.is_none() {
                self.first = Some((id, face));
            } else {
                self.others.insert(id, face);
            }
        }
    }
    pub fn source(&self, id: u32) -> Option<FontSource<'a>> {
        if let Some((first, face)) = self.first
            && first == id
        {
            return face.source;
        }
        self.others.get(&id)?.source
    }
    pub fn remember(&self, atlas: &mut GlyphAtlas, scope: FontScope) {
        for (id, face) in self
            .first
            .into_iter()
            .chain(self.others.iter().map(|(&id, &face)| (id, face)))
        {
            if let Some(key) = face.key {
                atlas.remember_font(scope, id, key);
            }
        }
    }
}

/// Work caps for a single speculative load.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct GlyphPrewarmBudget {
    /// Raster attempts, including empty glyphs.
    pub max_new_glyphs: u32,
    /// Page replacements allowed during this call.
    pub max_evictions: u32,
}
impl Default for GlyphPrewarmBudget {
    fn default() -> Self {
        Self {
            max_new_glyphs: 64,
            max_evictions: 1,
        }
    }
}

/// One public text range and the same raster inputs used at draw time.
#[derive(Debug)]
pub struct GlyphPrewarmRequest<'a> {
    scope: FontScope,
    surface: UiSurface,
    transform: Matrix,
    glyphs: &'a [PositionedGlyph],
    source: GlyphRunSource,
    mode: TextRenderMode,
    stroke_width: f32,
    budget: GlyphPrewarmBudget,
}
impl<'a> GlyphPrewarmRequest<'a> {
    /// Selects a range of the supplied glyph storage. Only public Text runs are accepted.
    pub fn new(
        scope: FontScope,
        (surface, transform): (UiSurface, Matrix),
        glyphs: &'a [PositionedGlyph],
        source: GlyphRunSource,
    ) -> Self {
        Self {
            scope,
            surface,
            transform,
            glyphs,
            source,
            mode: TextRenderMode::Auto,
            stroke_width: 0.,
            budget: Default::default(),
        }
    }
    /// Chooses the requested representation.
    pub fn with_render_mode(mut self, mode: TextRenderMode) -> Self {
        self.mode = mode;
        self
    }
    /// Sets the full logical outline width.
    pub fn with_stroke_width(mut self, width: f32) -> Self {
        self.stroke_width = width;
        self
    }
    /// Sets the local allowance within the shared frame.
    pub fn with_budget(mut self, budget: GlyphPrewarmBudget) -> Self {
        self.budget = budget;
        self
    }
}
/// Counts placements by outcome without identifying their source.
#[derive(Debug, Default, Clone, Copy)]
#[non_exhaustive]
pub struct GlyphWarmupProgress {
    /// Input placements.
    pub requested: u32,
    /// Existing tiles reused.
    pub already_resident: u32,
    /// New nonempty tiles admitted.
    pub newly_rasterized: u32,
    /// Placements without ink.
    pub empty: u32,
    /// Unfulfilled placements, including budget drops. Check pressure before retrying.
    pub deferred: u32,
    /// Strongest retryable pressure, then budget exhaustion once retries are complete.
    pub pressure: GlyphAtlasPressure,
}
impl WgpuUiRenderer {
    /// Warms public glyphs using the same placement and baking paths as prepare.
    pub fn prewarm_glyphs(
        &mut self,
        queue: &wgpu::Queue,
        request: GlyphPrewarmRequest<'_>,
        fonts: &dyn FontResolver,
    ) -> Result<GlyphWarmupProgress, RenderError> {
        let GlyphPrewarmRequest {
            scope,
            surface,
            transform,
            glyphs,
            source,
            mode,
            stroke_width,
            budget,
        } = request;
        let GlyphRunSource::Text { start, count } = source else {
            return Err(RenderError::RestrictedGlyphPrewarm);
        };
        super::prepare::validated_viewport(surface).ok_or(RenderError::InvalidSurface)?;
        let glyphs = glyphs
            .get(
                start as usize
                    ..start
                        .checked_add(count)
                        .ok_or(RenderError::InvalidGlyphRange)? as usize,
            )
            .ok_or(RenderError::InvalidGlyphRange)?;
        let mut faces = Faces::default();
        faces.add(fonts, glyphs, true);
        let world = matches!(surface, UiSurface::WorldSpace3D { .. });
        let raster = snap::glyph_raster(surface.scale_factor(), transform, world);
        let distance = snap::glyph_distance(transform, world);
        let mut a = self.atlas.prepare(
            GlyphPriority::Prewarm,
            budget.max_new_glyphs.min(self.max_new_glyphs),
            budget
                .max_evictions
                .min(self.admission_limits.glyph_evictions(None)),
            false,
        );
        faces.remember(&mut a, scope);
        a.mode = Default::default();
        a.text_mode = mode;
        let mut ink = ClippedInk::default();
        let mut progress = GlyphWarmupProgress {
            requested: count,
            ..Default::default()
        };
        let mut pins = std::mem::take(&mut self.glyph_pin_scratch);
        let result = glyphs
            .iter()
            .try_for_each(|&glyph| -> Result<(), RenderError> {
                let before = (a.rasterizations, a.deferred, a.budget_dropped);
                let tile = a.tile(
                    &self.device,
                    (
                        scope,
                        glyph,
                        crate::atlas::GlyphTilePaint {
                            stroke_width,
                            ..Default::default()
                        },
                    ),
                    (raster, distance, fret_render::SnapMode::Pixel),
                    &|id| faces.source(id),
                    (&mut pins, &mut ink),
                    |_| true,
                )?;
                match tile {
                    Some(_) if a.rasterizations == before.0 => progress.already_resident += 1,
                    Some(_) => progress.newly_rasterized += 1,
                    None if a.deferred != before.1 || a.budget_dropped != before.2 => {
                        progress.deferred += 1
                    }
                    None => progress.empty += 1,
                }
                Ok(())
            });
        pins.clear();
        if pins.capacity() <= super::MAX_GLYPH_PIN_SCRATCH_CAP {
            self.glyph_pin_scratch = pins;
        }
        a.flush(&self.device, queue)?;
        progress.pressure = a.retry_pressure.with_budget_status(a.budget_exhausted);
        result.map(|()| progress)
    }
}
