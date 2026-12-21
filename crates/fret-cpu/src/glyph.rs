//! Bounded CPU raster cache for text and vector icons.

mod mask;

use std::fmt;

#[cfg(test)]
use fret_render::FontSource;
use fret_render::{
    Affine2d, Color, FontResolver, FontScope, GradientView, Icon, IconId, PixelSnap,
    PositionedGlyph, Rect, SnapMode,
    raster::{
        GlyphDistance, GlyphDistanceField, GlyphPlacement, GlyphRaster, GlyphRasterizer,
        GlyphVariant, IconRasterSize, IconRasterizer, MAX_MASK_EXTENT, RasterImage, fit_image,
    },
};
use rustc_hash::FxHashMap;

pub(crate) use mask::PlacedMask;

use crate::quad::PreparedGradient;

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
const ENTRY_OVERHEAD: usize = size_of::<(MaskKey, Entry)>() + 2 * size_of::<usize>();
const MAX_CLIPPED_INK: usize = 256;
pub(super) const CLIPPED_INK_ENTRY_BYTES: usize =
    size_of::<(MaskKey, Rect)>() + 2 * size_of::<usize>();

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
enum MaskKey {
    Text(FontScope, GlyphVariant, bool),
    Icon(IconId, [u32; 2]),
}

struct Entry {
    mask: Option<PlacedMask>,
    older: Option<MaskKey>,
    newer: Option<MaskKey>,
}

impl Entry {
    fn bytes(mask: Option<&PlacedMask>) -> usize {
        ENTRY_OVERHEAD + mask.map_or(0, PlacedMask::sample_bytes)
    }
}

/// Byte-budgeted LRU cache of immutable glyph and icon raster masks.
///
/// The default budget is 8 MiB. A frame can retain a shared reference to a mask
/// after eviction, so prepared draws remain valid even with a very small budget.
pub struct CpuGlyphCache {
    entries: FxHashMap<MaskKey, Entry>,
    clipped_ink: FxHashMap<MaskKey, Rect>,
    oldest: Option<MaskKey>,
    newest: Option<MaskKey>,
    max_bytes: usize,
    mask_bytes: usize,
    rasterizer: GlyphRasterizer,
    distance_field: GlyphDistanceField,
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
            .field("entries", &self.entries.len())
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
            entries: FxHashMap::default(),
            clipped_ink: FxHashMap::default(),
            oldest: None,
            newest: None,
            max_bytes,
            mask_bytes: 0,
            rasterizer: GlyphRasterizer::default(),
            distance_field: GlyphDistanceField::default(),
            icon_rasterizer: IconRasterizer::default(),
            scratch: RasterImage::new(),
            world_space: false,
            #[cfg(test)]
            rasterizations: 0,
        }
    }

    /// Changes the budget. Eviction drops clipped bounds first, then the least recently used masks.
    pub fn set_max_bytes(&mut self, max_bytes: usize) {
        if max_bytes < self.max_bytes {
            self.trim_to(max_bytes);
            self.entries.shrink_to_fit();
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
        self.entries = FxHashMap::default();
        self.clipped_ink = FxHashMap::default();
        self.oldest = None;
        self.newest = None;
        self.mask_bytes = 0;
        self.rasterizer = GlyphRasterizer::default();
        self.distance_field = GlyphDistanceField::default();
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
            (paint.0, paint.1, false),
            transform,
            fonts,
            None,
        )
    }

    pub(crate) fn glyph_for_replay(
        &mut self,
        scope: FontScope,
        glyph: PositionedGlyph,
        (offset, stroke_width, has_gradient): ([f32; 2], f32, bool),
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
        raster.snap &= !self.world_space;
        raster.offset = std::array::from_fn(|axis| raster.offset[axis] + origin[axis]);
        let [a, b, c, d, ..] = transform.to_cols_array();
        let distance = if a > 0.0 && a == d && b == 0.0 && c == 0.0 {
            GlyphDistance::Upright
        } else {
            GlyphDistance::Transformed
        };
        let nominal = (has_gradient && !self.world_space)
            .then(|| distance.raster(raster, glyph.key.size_px_q4))
            .flatten();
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
        let mut distance = nominal.is_some();
        if let Some(mask) = self.cached_glyph(scope, placement, distance, needed) {
            return Ok(mask);
        }
        let projected = nominal.and_then(|_| raster.placement_with_snap(glyph, stroke_width, snap));
        if let Some(projected) = projected {
            let key = MaskKey::Text(scope, projected.variant.unhinted(), false);
            if self.entries.get(&key).is_some_and(|entry| {
                entry
                    .mask
                    .as_ref()
                    .is_some_and(|mask| mask.has_native_color(false))
            }) {
                return Ok(self.cached_glyph(scope, projected, false, needed).flatten());
            }
        }
        let key = MaskKey::Text(scope, placement.variant, distance);
        if let Some((replay, &ink)) = replay.as_ref().zip(self.clipped_ink.get(&key))
            && !(replay.needed)(placement.bounds(ink))
        {
            return Ok(None);
        }
        let font_id = placement.variant.glyph.font_id;
        let source = fonts
            .resolve_font(font_id)
            .ok_or(GlyphError::MissingFont(font_id))?;
        if let Some(projected) = projected
            && projected.variant.stroke_q4 == 0
            && GlyphRasterizer::has_color_source(source, projected.variant.glyph)
        {
            distance = false;
            placement = projected;
        }
        let key = MaskKey::Text(scope, placement.variant, distance);
        let unhinted = MaskKey::Text(scope, placement.variant.unhinted(), distance);
        let known_ink = self.clipped_ink.get(&key);
        if let Some((replay, &ink)) = replay.as_ref().zip(known_ink)
            && !(replay.needed)(placement.bounds(ink))
        {
            return Ok(None);
        }
        let mask = {
            let mut scaler = self
                .rasterizer
                .scale(scope, source, placement.variant, MAX_MASK_EXTENT)
                .ok_or(GlyphError::InvalidFont(font_id))?;
            // Hinted outlines and skewed strokes can extend beyond the unhinted probe.
            if let Some(replay) = &replay
                && known_ink.is_none()
                && !placement.variant.hint_mode
                && (placement.variant.stroke_q4 == 0 || source.skew_degrees.is_none())
                && (replay.probe_visible_pens
                    || !(replay.needed)(placement.bounds(Rect::new(0.0, 0.0, 1.0, 1.0))))
            {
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
            let mask = scaler.render_into(&mut self.scratch).and_then(|bitmap| {
                if distance && bitmap.outline {
                    let bounds = self.distance_field.encode(
                        &mut self.scratch,
                        bitmap.bounds,
                        MAX_MASK_EXTENT,
                        false,
                    )?;
                    Some(PlacedMask::from_distance(&self.scratch, bounds))
                } else {
                    fit_image(&mut self.scratch, MAX_MASK_EXTENT);
                    let mut mask = PlacedMask::from_image(&self.scratch, bitmap.bounds);
                    mask.hint_independent = bitmap.hint_independent;
                    Some(mask)
                }
            });
            if mask.as_ref().is_some_and(|mask| mask.hint_independent) {
                if let Some(resident) = self
                    .entries
                    .get_mut(&unhinted)
                    .and_then(|entry| entry.mask.as_mut())
                {
                    resident.hint_independent = true;
                    return Ok(self
                        .cached(unhinted, |mask| needed(placement, mask))
                        .flatten()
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
        scope: FontScope,
        placement: GlyphPlacement,
        distance: bool,
        needed: impl Fn(GlyphPlacement, Option<&PlacedMask>) -> bool,
    ) -> Option<Option<PlacedMask>> {
        let key = MaskKey::Text(scope, placement.variant, distance);
        let unhinted = MaskKey::Text(scope, placement.variant.unhinted(), distance);
        let needed = |mask: Option<&PlacedMask>| needed(placement, mask);
        let mask = self.cached(key, needed).or_else(|| {
            self.entries
                .get(&unhinted)
                .and_then(|entry| entry.mask.as_ref())
                .is_some_and(|mask| mask.hint_independent)
                .then(|| self.cached(unhinted, needed))
                .flatten()
        })?;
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
        let entry = self.entries.get(&key)?;
        if !needed(entry.mask.as_ref()) {
            return Some(None);
        }
        let mask = entry.mask.clone();
        if entry.newer.is_some() {
            let (older, newer) = (entry.older, entry.newer);
            self.unlink(older, newer);
            let older = self.append_newest(key);
            let entry = self.entries.get_mut(&key)?;
            entry.older = older;
            entry.newer = None;
        }
        Some(mask)
    }

    fn store(&mut self, key: MaskKey, mask: Option<PlacedMask>) {
        let bytes = Entry::bytes(mask.as_ref());
        let Some(remaining) = self.max_bytes.checked_sub(bytes) else {
            return;
        };
        self.trim_to(remaining);
        let older = self.append_newest(key);
        self.entries.insert(
            key,
            Entry {
                mask,
                older,
                newer: None,
            },
        );
        self.mask_bytes += bytes;
    }

    fn trim_to(&mut self, bytes: usize) {
        if self.resident_bytes() > bytes {
            self.clipped_ink.clear();
        }
        while self.mask_bytes > bytes {
            let Some(entry) = self.oldest.and_then(|key| self.entries.remove(&key)) else {
                self.clear();
                return;
            };
            self.unlink(entry.older, entry.newer);
            self.mask_bytes -= Entry::bytes(entry.mask.as_ref());
        }
    }

    fn append_newest(&mut self, key: MaskKey) -> Option<MaskKey> {
        let older = self.newest.replace(key);
        if let Some(entry) = older.and_then(|older| self.entries.get_mut(&older)) {
            entry.newer = Some(key);
            older
        } else {
            self.oldest = Some(key);
            None
        }
    }

    fn unlink(&mut self, older: Option<MaskKey>, newer: Option<MaskKey>) {
        if let Some(entry) = older.and_then(|key| self.entries.get_mut(&key)) {
            entry.newer = newer;
        } else {
            self.oldest = newer;
        }
        if let Some(entry) = newer.and_then(|key| self.entries.get_mut(&key)) {
            entry.older = older;
        } else {
            self.newest = older;
        }
    }
}

#[cfg(test)]
mod tests;
