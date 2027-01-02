//! Bounded CPU raster cache for text and vector icons.

mod mask;

use std::{collections::VecDeque, fmt};

#[cfg(test)]
use fret_render::FontSource;
use fret_render::{
    Affine2d, Color, FontResolver, FontScope, GradientView, Icon, IconId, PixelSnap,
    PositionedGlyph, Rect, SnapMode, TextRenderMode,
    raster::{
        BakedGlyphRepresentation, GlyphBakeRecipe, GlyphDistance, GlyphPlacement, GlyphRaster,
        GlyphRasterizer, GlyphVariant, IconRasterSize, IconRasterizer, MAX_MASK_EXTENT,
        RasterImage,
    },
};
use rustc_hash::FxHashMap;

pub(crate) use mask::PlacedMask;

use crate::quad::PreparedGradient;

#[derive(Debug)]
pub(crate) struct GlyphGradient {
    bounds: Rect,
    gradient: PreparedGradient,
}

impl GlyphGradient {
    pub(crate) fn new(gradient: GradientView<'_>, bounds: Rect) -> Option<Self> {
        if bounds.width <= 0.0
            || bounds.height <= 0.0
            || ![bounds.x, bounds.y, bounds.width, bounds.height]
                .into_iter()
                .all(f32::is_finite)
        {
            return None;
        }
        Some(Self {
            bounds,
            gradient: PreparedGradient::new(gradient, [bounds.width, bounds.height])?,
        })
    }

    pub(crate) fn color(&self, [x, y]: [f32; 2], opacity: f32) -> Color {
        let Rect {
            x: left,
            y: top,
            width,
            height,
        } = self.bounds;
        let [r, g, b, a] = self.gradient.sample(
            [x - left - width * 0.5, y - top - height * 0.5],
            [width, height],
        );
        if a > 0.0 {
            Color::from_linear(r / a, g / a, b / a, opacity * a)
        } else {
            Color::TRANSPARENT
        }
    }
}

const DEFAULT_MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_FONT_KEYS: usize = 4096;
const NONE: u32 = u32::MAX;
// Keep the original fixed per-mask budget charge independent of slot layout.
const ENTRY_OVERHEAD: usize =
    size_of::<(MaskKey, Option<PlacedMask>, [Option<MaskKey>; 2])>() + 2 * size_of::<usize>();
const MAX_CLIPPED_INK: usize = 256;
pub(super) const CLIPPED_INK_ENTRY_BYTES: usize =
    size_of::<(MaskKey, Rect)>() + 2 * size_of::<usize>();

#[derive(Clone, Copy, Default)]
pub(crate) struct GlyphPass {
    pub offset: [f32; 2],
    pub stroke_width: f32,
    pub has_gradient: bool,
    pub mode: TextRenderMode,
}

pub(crate) struct GlyphReplay<'a> {
    pub needed: &'a dyn Fn(Rect) -> bool,
    pub probe_visible_pens: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GlyphError {
    MissingFont(u32),
    InvalidFont(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum MaskFont {
    Scoped(FontScope),
    Instance(fret_render::FontInstanceKey),
}

impl MaskFont {
    fn key(
        self,
        mut variant: GlyphVariant,
        representation: BakedGlyphRepresentation,
        nearest_bitmap: bool,
    ) -> MaskKey {
        if matches!(self, Self::Instance(_)) {
            variant = variant.without_font_id();
        }
        MaskKey::Text(self, variant, representation, nearest_bitmap)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum MaskKey {
    Text(MaskFont, GlyphVariant, BakedGlyphRepresentation, bool),
    Icon(IconId, [u32; 2]),
}

struct Slot {
    key: MaskKey,
    mask: Option<PlacedMask>,
    older: u32,
    newer: u32,
}

impl Slot {
    fn bytes(mask: Option<&PlacedMask>) -> usize {
        ENTRY_OVERHEAD + mask.map_or(0, PlacedMask::sample_bytes)
    }
}

/// Byte-budgeted LRU cache of immutable glyph and icon raster masks.
///
/// The default budget is 8 MiB. A frame can retain a shared reference to a mask
/// after eviction, so prepared draws remain valid even with a very small budget.
pub struct CpuGlyphCache {
    slots: Vec<Slot>,
    free: Vec<u32>,
    index: FxHashMap<MaskKey, u32>,
    clipped_ink: FxHashMap<MaskKey, Rect>,
    oldest: u32,
    newest: u32,
    max_bytes: usize,
    mask_bytes: usize,
    rasterizer: GlyphRasterizer,
    text_mode: fret_render::TextRenderMode,
    font_keys: FxHashMap<(FontScope, u32), fret_render::FontInstanceKey>,
    bitmap_strikes: FxHashMap<(MaskFont, u32, u16, u16), Option<u16>>,
    font_order: VecDeque<(FontScope, u32)>,
    last_font: Option<(FontScope, u32, fret_render::FontInstanceKey)>,
    icon_rasterizer: IconRasterizer,
    scratch: RasterImage,
    // Projected panels preserve fractional pen positions in their coverage raster.
    pub(super) world_space: bool,
    #[cfg(test)]
    pub(crate) rasterizations: usize,
}

impl fmt::Debug for CpuGlyphCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CpuGlyphCache")
            .field("entries", &self.index.len())
            .field("max_bytes", &self.max_bytes)
            .field("resident_bytes", &self.resident_bytes())
            .finish_non_exhaustive()
    }
}

impl Default for CpuGlyphCache {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_BYTES)
    }
}

impl CpuGlyphCache {
    /// Creates a cache with a resident byte budget. A zero budget disables caching.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            index: FxHashMap::default(),
            clipped_ink: FxHashMap::default(),
            oldest: NONE,
            newest: NONE,
            max_bytes,
            mask_bytes: 0,
            rasterizer: GlyphRasterizer::default(),
            text_mode: Default::default(),
            font_keys: FxHashMap::default(),
            bitmap_strikes: FxHashMap::default(),
            font_order: VecDeque::new(),
            last_font: None,
            icon_rasterizer: IconRasterizer::default(),
            scratch: RasterImage::new(),
            world_space: false,
            #[cfg(test)]
            rasterizations: 0,
        }
    }

    /// Returns the default raster policy for automatic text runs.
    pub const fn text_render_mode(&self) -> TextRenderMode {
        self.text_mode
    }

    /// Selects the default raster policy for automatic text runs. Cached images remain reusable.
    pub fn set_text_render_mode(&mut self, mode: fret_render::TextRenderMode) {
        self.text_mode = mode;
    }

    /// Changes the budget. Eviction drops clipped bounds first, then the least recently used masks.
    pub fn set_max_bytes(&mut self, max_bytes: usize) {
        if max_bytes < self.max_bytes {
            self.trim_to(max_bytes);
            if max_bytes == 0 {
                self.last_font = None;
                self.font_keys.clear();
                self.bitmap_strikes.clear();
                self.font_order.clear();
                self.font_keys.shrink_to_fit();
                self.bitmap_strikes.shrink_to_fit();
                self.font_order.shrink_to_fit();
            }
            // Budget changes are cold. Repack live slots in recency order
            // so a formerly large cache releases its backing storage too.
            if !self.free.is_empty() {
                let mut slots = std::mem::take(&mut self.slots);
                self.free = Vec::new();
                self.slots.reserve_exact(self.index.len());
                self.index.clear();
                let mut id = self.oldest;
                self.oldest = NONE;
                self.newest = NONE;
                self.mask_bytes = 0;
                while id != NONE {
                    let slot = &mut slots[id as usize];
                    self.store(slot.key, slot.mask.take());
                    id = slot.newer;
                }
            }
            self.index.shrink_to_fit();
            self.clipped_ink.shrink_to_fit();
        }
        self.max_bytes = max_bytes;
    }

    /// Sample bytes plus fixed charges for mask entries and clipped ink bounds.
    /// Reusable raster scratch and masks held only by prepared frames are outside this budget.
    pub fn resident_bytes(&self) -> usize {
        self.mask_bytes + self.clipped_ink.len() * CLIPPED_INK_ENTRY_BYTES
    }

    /// Drops cached masks and forgets cached font identities.
    pub fn clear(&mut self) {
        self.slots = Vec::new();
        self.free = Vec::new();
        self.index = FxHashMap::default();
        self.clipped_ink = FxHashMap::default();
        self.oldest = NONE;
        self.newest = NONE;
        self.mask_bytes = 0;
        self.rasterizer = GlyphRasterizer::default();
        self.font_keys.clear();
        self.bitmap_strikes.clear();
        self.font_order.clear();
        self.last_font = None;
    }

    fn remember_font(&mut self, scope: FontScope, id: u32, key: fret_render::FontInstanceKey) {
        if self.max_bytes == 0 {
            return;
        }
        if let Some(existing) = self.font_keys.get_mut(&(scope, id)) {
            *existing = key;
            return;
        }
        if self.font_order.len() == MAX_FONT_KEYS
            && let Some(old) = self.font_order.pop_front()
        {
            self.font_keys.remove(&old);
        }
        self.font_keys.insert((scope, id), key);
        self.font_order.push_back((scope, id));
    }

    #[cfg(test)]
    fn glyph(
        &mut self,
        scope: FontScope,
        glyph: PositionedGlyph,
        paint: ([f32; 2], f32),
        transform: (Affine2d, f32, SnapMode, [f32; 2]),
        fonts: &dyn FontResolver,
    ) -> Result<Option<PlacedMask>, GlyphError> {
        self.glyph_for_replay(
            scope,
            glyph,
            GlyphPass {
                offset: paint.0,
                stroke_width: paint.1,
                has_gradient: false,
                mode: self.text_mode,
            },
            transform,
            fonts,
            None,
        )
    }

    pub(crate) fn glyph_for_replay(
        &mut self,
        scope: FontScope,
        glyph: PositionedGlyph,
        pass: GlyphPass,
        (transform, scale, snap, origin): (Affine2d, f32, SnapMode, [f32; 2]),
        fonts: &dyn FontResolver,
        replay: Option<GlyphReplay<'_>>,
    ) -> Result<Option<PlacedMask>, GlyphError> {
        self.resolve_mask(
            scope,
            glyph,
            pass,
            (transform, scale, snap, origin),
            fonts,
            replay,
        )
        .map(|mask| {
            mask.map(|mut mask| {
                mask.set_sampling(pass.mode);
                mask
            })
        })
    }

    fn resolve_mask(
        &mut self,
        scope: FontScope,
        glyph: PositionedGlyph,
        GlyphPass {
            offset,
            stroke_width,
            has_gradient,
            mode,
        }: GlyphPass,
        (transform, scale, snap, origin): (Affine2d, f32, SnapMode, [f32; 2]),
        fonts: &dyn FontResolver,
        replay: Option<GlyphReplay<'_>>,
    ) -> Result<Option<PlacedMask>, GlyphError> {
        let glyph = PositionedGlyph {
            x: glyph.x + offset[0],
            y: glyph.y + offset[1],
            ..glyph
        };
        let Some(mut raster) = GlyphRaster::screen(scale, transform) else {
            return Ok(None);
        };
        raster = raster.with_snap(raster.snap() && !self.world_space);
        raster = raster.with_offset(std::array::from_fn(|axis| {
            raster.offset()[axis] + origin[axis]
        }));
        let [a, b, c, d, ..] = transform.to_cols_array();
        let distance = if a > 0.0 && a == d && b == 0.0 && c == 0.0 {
            GlyphDistance::Upright
        } else {
            GlyphDistance::Transformed
        };
        let precomputed = fonts.resolve_font_key(glyph.key.font_id);
        if let Some(key) = precomputed {
            self.remember_font(scope, glyph.key.font_id, key);
        }
        let resolved_key =
            precomputed.or_else(|| self.font_keys.get(&(scope, glyph.key.font_id)).copied());
        let font = resolved_key.map_or(MaskFont::Scoped(scope), MaskFont::Instance);
        let nearest_bitmap = matches!(mode, TextRenderMode::PixelCrisp { .. });
        let nominal = match mode {
            TextRenderMode::PixelCrisp { base_ppem, .. } => {
                let size_q4 = glyph.key.size_px_q4.max(1);
                let zoom = if base_ppem != 0 {
                    f32::from(base_ppem) * 16.0 / f32::from(size_q4)
                } else if stroke_width == 0.0 {
                    let font_key_id = match font {
                        MaskFont::Instance(_) => 0,
                        MaskFont::Scoped(_) => glyph.key.font_id,
                    };
                    let strike_key = (font, font_key_id, glyph.key.glyph_id, size_q4);
                    let strike_q4 = if let Some(&cached) = self.bitmap_strikes.get(&strike_key) {
                        cached
                    } else if let Some(source) = fonts.resolve_font(glyph.key.font_id) {
                        let resolved = GlyphRasterizer::nearest_bitmap_strike_ppem(
                            source,
                            glyph.key.glyph_id,
                            f32::from(size_q4) / 16.0,
                        )
                        .map(|ppem| (ppem * 16.0).round().clamp(1.0, f32::from(u16::MAX)) as u16);
                        if self.max_bytes != 0 {
                            if self.bitmap_strikes.len() >= MAX_FONT_KEYS {
                                self.bitmap_strikes.clear();
                            }
                            self.bitmap_strikes.insert(strike_key, resolved);
                        }
                        resolved
                    } else {
                        None
                    };
                    strike_q4.map_or(1.0, |q4| f32::from(q4) / f32::from(size_q4))
                } else {
                    1.0
                };
                raster = raster.with_snap(false).with_zoom(zoom);
                None
            }
            TextRenderMode::Sdf | TextRenderMode::Mtsdf => {
                GlyphDistance::Transformed.raster(raster, glyph.key.size_px_q4)
            }
            TextRenderMode::Auto if has_gradient && !self.world_space => {
                distance.raster(raster, glyph.key.size_px_q4)
            }
            _ => None,
        };
        let Some(mut placement) =
            nominal
                .unwrap_or(raster)
                .placement_with_snap(glyph, stroke_width, snap)
        else {
            return Ok(None);
        };
        let needed = |placement: GlyphPlacement, mask: Option<&PlacedMask>| {
            replay.as_ref().is_none_or(|replay| {
                mask.is_some_and(|m| (replay.needed)(placement.bounds(m.bounds)))
            })
        };
        let mut representation = match (nominal, mode) {
            (None, _) => BakedGlyphRepresentation::Coverage,
            (_, TextRenderMode::Mtsdf) => BakedGlyphRepresentation::Mtsdf,
            _ => BakedGlyphRepresentation::Sdf,
        };
        if let Some(mask) =
            self.cached_glyph(font, placement, representation, nearest_bitmap, needed)
        {
            return Ok(mask);
        }
        let projected = nominal.and_then(|_| raster.placement_with_snap(glyph, stroke_width, snap));
        if let Some(projected) = projected {
            let key = font.key(
                projected.variant.unhinted(),
                BakedGlyphRepresentation::Coverage,
                nearest_bitmap,
            );
            if self.index.get(&key).is_some_and(|&id| {
                self.slots[id as usize]
                    .mask
                    .as_ref()
                    .is_some_and(|mask| mask.has_native_color(false))
            }) {
                return Ok(self
                    .cached_glyph(
                        font,
                        projected,
                        BakedGlyphRepresentation::Coverage,
                        nearest_bitmap,
                        needed,
                    )
                    .flatten());
            }
        }
        let key = font.key(placement.variant, representation, nearest_bitmap);
        if let Some((replay, &ink)) = replay.as_ref().zip(self.clipped_ink.get(&key))
            && !(replay.needed)(placement.bounds(ink))
        {
            return Ok(None);
        }
        let font_id = placement.variant.glyph().font_id;
        let source = fonts
            .resolve_font(font_id)
            .ok_or(GlyphError::MissingFont(font_id))?;
        if let Some(projected) = projected
            && projected.variant.stroke_q4() == 0
            && GlyphRasterizer::has_color_source(source, projected.variant.glyph())
        {
            representation = BakedGlyphRepresentation::Coverage;
            placement = projected;
        }
        let key = font.key(placement.variant, representation, nearest_bitmap);
        let unhinted = font.key(placement.variant.unhinted(), representation, nearest_bitmap);
        let known_ink = self.clipped_ink.get(&key);
        if let Some((replay, &ink)) = replay.as_ref().zip(known_ink)
            && !(replay.needed)(placement.bounds(ink))
        {
            return Ok(None);
        }
        let mask = {
            // Hinted outlines and skewed strokes can extend beyond the unhinted probe.
            if let Some(replay) = &replay
                // The outline excludes distance-field padding, which is part of
                // the layer crop even where the tile is transparent.
                && representation == BakedGlyphRepresentation::Coverage
                && known_ink.is_none()
                && !placement.variant.hint_mode()
                && (placement.variant.stroke_q4() == 0 || source.skew_degrees().is_none())
                && (replay.probe_visible_pens
                    || !(replay.needed)(placement.bounds(Rect::new(0.0, 0.0, 1.0, 1.0))))
            {
                let mut scaler = self
                    .rasterizer
                    .scale(scope, source, placement.variant, MAX_MASK_EXTENT)
                    .ok_or(GlyphError::InvalidFont(font_id))?;
                let mut ink = None;
                scaler.ink_may_reach_clip(|bounds| {
                    ink = Some(bounds);
                    true
                });
                // Bitmap, color, and unmeasurable outlines can leave the probe without a bound.
                if let Some(ink) = ink
                    && !(replay.needed)(placement.bounds(ink))
                {
                    if self.clipped_ink.len() == MAX_CLIPPED_INK {
                        self.clipped_ink.clear();
                    }
                    if self.max_bytes.saturating_sub(self.resident_bytes())
                        >= CLIPPED_INK_ENTRY_BYTES
                    {
                        self.clipped_ink.insert(key, ink);
                    }
                    return Ok(None);
                }
            }
            #[cfg(test)]
            {
                self.rasterizations += 1;
            }
            let variant = placement.variant;
            let recipe = GlyphBakeRecipe::new(representation, variant.glyph().size_px_q4)
                .with_stroke_q4(variant.stroke_q4())
                .with_hint_mode(variant.hint_mode())
                .with_nearest_bitmap(nearest_bitmap)
                .with_subpixel_x(variant.subpixel_x());
            let instance = resolved_key
                .or_else(|| {
                    self.last_font
                        .filter(|&(s, id, _)| (s, id) == (scope, font_id))
                        .map(|(_, _, key)| key)
                })
                .unwrap_or_else(|| fret_render::FontInstanceKey::from_font_source(&source));
            self.last_font = (self.max_bytes != 0).then_some((scope, font_id, instance));
            let mask = self
                .rasterizer
                .bake_glyph_with_key(&source, instance, variant.glyph().glyph_id, recipe)
                .map_err(|_| GlyphError::InvalidFont(font_id))?
                .map(PlacedMask::from_baked);
            if mask.as_ref().is_some_and(|mask| mask.hint_independent) {
                if let Some(&id) = self.index.get(&unhinted)
                    && let Some(resident) = self.slots[id as usize].mask.as_mut()
                {
                    resident.hint_independent = true;
                    return Ok(self
                        .touch(id, |mask| needed(placement, mask))
                        .and_then(|mask| mask.place_glyph(placement)));
                }
                self.store(unhinted, mask.clone());
            } else {
                self.store(key, mask.clone());
            }
            mask
        };
        Ok(mask.and_then(|mask| mask.place_glyph(placement)))
    }

    fn cached_glyph(
        &mut self,
        font: MaskFont,
        placement: GlyphPlacement,
        representation: BakedGlyphRepresentation,
        nearest_bitmap: bool,
        needed: impl Fn(GlyphPlacement, Option<&PlacedMask>) -> bool,
    ) -> Option<Option<PlacedMask>> {
        let key = font.key(placement.variant, representation, nearest_bitmap);
        let unhinted = font.key(placement.variant.unhinted(), representation, nearest_bitmap);
        let needed = |mask: Option<&PlacedMask>| needed(placement, mask);
        let id = self.index.get(&key).copied().or_else(|| {
            if key == unhinted {
                return None;
            }
            let &id = self.index.get(&unhinted)?;
            self.slots[id as usize]
                .mask
                .as_ref()?
                .hint_independent
                .then_some(id)
        })?;
        let mask = self.touch(id, needed);
        Some(mask.and_then(|mask| mask.place_glyph(placement)))
    }

    pub(crate) fn icon(
        &mut self,
        icon: &Icon,
        bounds: Rect,
        transform: Affine2d,
        scale: f32,
        mode: SnapMode,
        origin: [f32; 2],
    ) -> Option<PlacedMask> {
        let bounds = icon.fit_rect(bounds);
        let snap = (mode == SnapMode::Pixel)
            .then(|| PixelSnap::with_origin(scale, transform, origin))
            .flatten();
        let (raster, placement, density) =
            GlyphRaster::screen(scale, transform)?.icon_bounds(bounds, snap);
        let size = IconRasterSize::new(icon, raster, density, MAX_MASK_EXTENT)?;
        let key = MaskKey::Icon(icon.id(), size.pixels());
        let mask = if let Some(mask) = self.cached(key, |_| true) {
            mask
        } else {
            let mask = self
                .icon_rasterizer
                .render(icon, size, &mut self.scratch)
                .then(|| PlacedMask::from_image(&self.scratch, Rect::default()));
            self.store(key, mask.clone());
            mask
        }?;
        mask.placed(size.paint_bounds(placement))
    }

    fn cached(
        &mut self,
        key: MaskKey,
        needed: impl FnOnce(Option<&PlacedMask>) -> bool,
    ) -> Option<Option<PlacedMask>> {
        let &id = self.index.get(&key)?;
        Some(self.touch(id, needed))
    }

    fn touch(
        &mut self,
        id: u32,
        needed: impl FnOnce(Option<&PlacedMask>) -> bool,
    ) -> Option<PlacedMask> {
        let slot = &self.slots[id as usize];
        if !needed(slot.mask.as_ref()) {
            return None;
        }
        if id != self.newest {
            self.unlink(id);
            self.append_newest(id);
        }
        self.slots[id as usize].mask.clone()
    }

    fn store(&mut self, key: MaskKey, mask: Option<PlacedMask>) {
        let bytes = Slot::bytes(mask.as_ref());
        let Some(remaining) = self.max_bytes.checked_sub(bytes) else {
            return;
        };
        if let Some(id) = self.index.remove(&key) {
            self.recycle(id);
        }
        self.trim_to(remaining);
        let slot = Slot {
            key,
            mask,
            older: NONE,
            newer: NONE,
        };
        let id = if let Some(id) = self.free.pop() {
            self.slots[id as usize] = slot;
            id
        } else {
            if self.slots.len() >= NONE as usize {
                return;
            }
            let id = self.slots.len() as u32;
            self.slots.push(slot);
            id
        };
        self.index.insert(key, id);
        self.append_newest(id);
        self.mask_bytes += bytes;
    }

    fn trim_to(&mut self, bytes: usize) {
        if self.resident_bytes() > bytes {
            self.clipped_ink.clear();
        }
        while self.mask_bytes > bytes {
            let id = self.oldest;
            self.index.remove(&self.slots[id as usize].key);
            self.recycle(id);
        }
    }

    fn recycle(&mut self, id: u32) {
        self.unlink(id);
        let mask = self.slots[id as usize].mask.take();
        self.mask_bytes -= Slot::bytes(mask.as_ref());
        self.free.push(id);
    }

    fn append_newest(&mut self, id: u32) {
        let older = self.newest;
        if older == NONE {
            self.oldest = id;
        } else {
            self.slots[older as usize].newer = id;
        }
        self.slots[id as usize].older = older;
        self.slots[id as usize].newer = NONE;
        self.newest = id;
    }

    fn unlink(&mut self, id: u32) {
        let Slot { older, newer, .. } = self.slots[id as usize];
        if older == NONE {
            self.oldest = newer;
        } else {
            self.slots[older as usize].newer = newer;
        }
        if newer == NONE {
            self.newest = older;
        } else {
            self.slots[newer as usize].older = older;
        }
    }
}

#[cfg(test)]
mod tests;
