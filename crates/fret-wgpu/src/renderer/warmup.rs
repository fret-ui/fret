//! Public text preparation outside the render pass.
use super::{Matrix, RenderError, UiSurface, WgpuUiRenderer, snap};
use crate::{
    GlyphAtlasPressure, GlyphPinHandle, GlyphPriority,
    atlas::{ClippedInk, GlyphAtlas},
};
use fret_render::{
    FontInstanceKey, FontResolver, FontScope, FontSource, GlyphRunSource, PositionedGlyph,
    TextRenderMode,
};
use rustc_hash::FxHashMap;

struct Face<'a> {
    id: u32,
    source: Option<FontSource<'a>>,
    public: bool,
    key: Option<FontInstanceKey>,
}

/// Resolve borrowed font data before taking the shared atlas lock.
#[derive(Default)]
pub(super) struct Faces<'a> {
    indices: FxHashMap<u32, usize>,
    entries: Vec<Face<'a>>,
    last: Option<(u32, usize)>,
}

impl Faces<'static> {
    pub fn take<'a>(&mut self) -> Faces<'a> {
        std::mem::take(self)
    }
}

impl<'a> Faces<'a> {
    /// Drop every borrow. The same-layout, empty iterator collects in place so
    /// even lists with many fallback faces retain both allocations between frames,
    /// capped so a pathological frame cannot pin unbounded scratch capacity.
    pub fn recycle(mut self) -> Faces<'static> {
        const MAX_RETAINED_FACES: usize = 256;
        let indices = if self.indices.capacity() <= MAX_RETAINED_FACES {
            self.indices.clear();
            self.indices
        } else {
            FxHashMap::default()
        };
        let entries = if self.entries.capacity() <= MAX_RETAINED_FACES {
            self.entries.clear();
            self.entries.into_iter().map(|_| unreachable!()).collect()
        } else {
            Vec::new()
        };
        Faces {
            indices,
            entries,
            last: None,
        }
    }

    pub fn add(&mut self, fonts: &'a dyn FontResolver, glyphs: &[PositionedGlyph], public: bool) {
        for glyph in glyphs {
            let id = glyph.key.font_id;
            let index = match self.last {
                Some((last, index)) if last == id => index,
                _ => {
                    let index = *self.indices.entry(id).or_insert_with(|| {
                        let index = self.entries.len();
                        self.entries.push(Face {
                            id,
                            source: fonts.resolve_font(id),
                            public: false,
                            key: None,
                        });
                        index
                    });
                    self.last = Some((id, index));
                    index
                }
            };
            // A private run can precede the first public use of this face.
            let face = &mut self.entries[index];
            if public && !face.public {
                face.public = true;
                face.key = fonts.resolve_font_key(id);
            }
        }
    }

    pub fn source(&self, id: u32) -> Option<FontSource<'a>> {
        self.entries[*self.indices.get(&id)?].source
    }

    pub fn remember(&self, atlas: &mut GlyphAtlas, scope: FontScope) {
        for face in &self.entries {
            if let Some(key) = face.key {
                atlas.remember_font(scope, face.id, key);
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn retained_faces_resolve_each_id_once_and_only_request_public_keys() {
    use std::cell::Cell;
    struct Fonts {
        sources: Cell<u32>,
        keys: Cell<u32>,
    }
    impl FontResolver for Fonts {
        fn resolve_font(&self, id: u32) -> Option<FontSource<'_>> {
            self.sources.set(self.sources.get() + 1);
            Some(FontSource::new(&[], id, &[], false, None))
        }
        fn resolve_font_key(&self, id: u32) -> Option<FontInstanceKey> {
            assert!(id < 8, "private-only face");
            self.keys.set(self.keys.get() + 1);
            None
        }
    }
    let glyphs: [_; 16] = std::array::from_fn(|i| PositionedGlyph {
        key: fret_render::GlyphKey {
            font_id: i as u32,
            glyph_id: 1,
            size_px_q4: 256,
        },
        x: 0.,
        y: 0.,
    });
    let mut scratch = Faces::default();
    let mut frame = || {
        let fonts = Fonts {
            sources: Cell::new(0),
            keys: Cell::new(0),
        };
        let mut faces = scratch.take();
        faces.add(&fonts, &glyphs, false);
        faces.add(&fonts, &glyphs[..8], true);
        faces.add(&fonts, &glyphs[..8], true);
        assert_eq!((fonts.sources.get(), fonts.keys.get()), (16, 8));
        assert_eq!(faces.source(15).unwrap().index(), 15);
        scratch = faces.recycle();
    };
    frame();
    let allocations = allocation_counter::measure(frame);
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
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
pub struct GlyphPrewarmRequest<'a> {
    scope: FontScope,
    surface: UiSurface,
    transform: Matrix,
    glyphs: &'a [PositionedGlyph],
    source: GlyphRunSource,
    mode: TextRenderMode,
    stroke_width: f32,
    budget: GlyphPrewarmBudget,
    fonts: Option<&'a dyn FontResolver>,
}

impl std::fmt::Debug for GlyphPrewarmRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlyphPrewarmRequest")
            .field("scope", &self.scope)
            .field("mode", &self.mode)
            .field("budget", &self.budget)
            .finish_non_exhaustive()
    }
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
            fonts: None,
        }
    }
    /// Supplies faces for pinning cold glyphs. Ordinary warmup uses its explicit resolver.
    pub fn with_fonts(mut self, fonts: &'a dyn FontResolver) -> Self {
        self.fonts = Some(fonts);
        self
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
        self.warm_glyphs(queue, request, fonts, false)
            .map(|(progress, _)| progress)
    }

    /// Warms public text and leases all dynamic pages reached by this call.
    /// Use [GlyphPrewarmRequest::with_fonts] for cold glyphs. Without a resolver,
    /// missing glyphs return [RenderError::MissingFont]. Deferred glyphs are not leased.
    /// On failure, uploaded tiles may remain cached but no new lease survives.
    pub fn prewarm_and_pin_glyphs(
        &mut self,
        queue: &wgpu::Queue,
        request: GlyphPrewarmRequest<'_>,
    ) -> Result<(GlyphWarmupProgress, GlyphPinHandle), RenderError> {
        let empty = fret_render::font_resolver(|_| None);
        let fonts = request.fonts.unwrap_or(&empty);
        self.warm_glyphs(queue, request, fonts, true)
    }

    /// Releases the handle's leases and signals capacity reclamation once the last
    /// overlapping handle releases a live page. Dropping the handle has the same effect.
    pub fn unpin_glyphs(&mut self, handle: GlyphPinHandle) {
        drop(handle);
    }

    /// Distinct dynamic pages held by warmup handles in the shared public cache.
    pub fn pinned_glyph_page_count(&self) -> usize {
        self.atlas.lock().pinned_glyph_page_count()
    }

    fn warm_glyphs(
        &mut self,
        queue: &wgpu::Queue,
        request: GlyphPrewarmRequest<'_>,
        fonts: &dyn FontResolver,
        pin: bool,
    ) -> Result<(GlyphWarmupProgress, GlyphPinHandle), RenderError> {
        let GlyphPrewarmRequest {
            scope,
            surface,
            transform,
            glyphs,
            source,
            mode,
            stroke_width,
            budget,
            fonts: _,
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
        let mut faces = self.faces.take();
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
        ink.policy = self.text_policy;
        let mut progress = GlyphWarmupProgress {
            requested: count,
            ..Default::default()
        };
        let mut pins = std::mem::take(&mut self.glyph_pin_scratch);
        pins.clear();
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
        self.faces = faces.recycle();
        let flushed = a.flush(&self.device, queue);
        let result = flushed.and(result).and_then(|()| {
            if pin {
                a.pin_prewarmed(&pins)
            } else {
                Ok(GlyphPinHandle::default())
            }
        });
        pins.clear();
        if pins.capacity() <= super::MAX_GLYPH_PIN_SCRATCH_CAP {
            self.glyph_pin_scratch = pins;
        }
        progress.pressure = a.retry_pressure.with_budget_status(a.budget_exhausted);
        drop(a);
        result.map(|handle| (progress, handle))
    }
}
