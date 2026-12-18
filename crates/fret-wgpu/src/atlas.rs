//! Glyph rasterization and storage for monochrome masks, vector icons, and color glyphs.

mod edt;
mod icon;
mod page;

use std::{
    collections::VecDeque,
    fmt,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use etagere::{Size, size2};
pub(crate) use fret_render::raster::GlyphRaster;
use fret_render::{
    FontScope, FontSource, IconId, PositionedGlyph, Rect,
    glyph::{GlyphMaskKind, GlyphMaskMeta},
    raster::{
        GlyphPlacement, GlyphRasterizer, GlyphVariant, IconRasterizer, MAX_MASK_EXTENT,
        RasterContent, RasterImage, fit_image,
    },
};
pub(crate) use icon::{AtlasRasterSource, IconRasterCursor};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{DistanceFieldMode, renderer::RenderError};
use page::{GrowOutcome, Page, PageKind, Slot};

const PAGE_SIZE: u32 = MAX_MASK_EXTENT + 2 * PADDING;
const PADDING: u32 = 1;
const MAX_EMPTY_GLYPHS: usize = 1024;
const RETAINED_CLIPPED_INK: usize = 4096;
const DEFAULT_NEW_GLYPHS: u32 = 384;
const _: () = assert!(MAX_EMPTY_GLYPHS >= (DEFAULT_NEW_GLYPHS as usize) * 2);
pub(crate) const DEFAULT_MAX_EVICTIONS: u32 = 4;
const SDF_PPEM: f32 = 48.0;

#[derive(Clone, Copy)]
pub(crate) enum GlyphDistance {
    Upright,
    Transformed,
    World,
}

impl GlyphDistance {
    fn nominal_ppem(self, raster: GlyphRaster, size_px_q4: u16) -> Option<f32> {
        match self {
            Self::World => Some(SDF_PPEM * raster.scale.clamp(1.0, 4.0)),
            Self::Transformed => Some(SDF_PPEM),
            Self::Upright if size_px_q4 > (MAX_MASK_EXTENT as u16) * 16 => Some(SDF_PPEM),
            Self::Upright
                if (!raster.snap || raster.zoom != 1.0)
                    && f32::from(size_px_q4) * raster.zoom > SDF_PPEM * 16.0 =>
            {
                Some(SDF_PPEM)
            }
            Self::Upright => None,
        }
    }
}

/// Limits on resident glyph atlas textures, including pages leased by recorded passes.
/// Reducing the budget preserves leased pages until their passes release them.
/// The default allows 64 pages and 64 MiB of texels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlyphAtlasBudget {
    /// Maximum number of resident texture pages.
    pub max_pages: usize,
    /// One byte per coverage or SDF texel and four bytes per color or MTSDF texel.
    pub max_bytes: u64,
}

/// What must happen before retrying glyph work deferred by the latest prepare.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum GlyphAtlasPressure {
    /// All visible glyph work completed.
    #[default]
    None,
    /// The next prepare has a fresh raster or eviction allowance.
    WorkQuota,
    /// Recorded draws must release their page leases after GPU submission or cancellation.
    AwaitingSubmit,
    /// Another prepared state retains required capacity until it is reprepared, purged, or dropped.
    PinnedByPeer,
}

impl Default for GlyphAtlasBudget {
    fn default() -> Self {
        Self {
            max_pages: 64,
            max_bytes: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Variant {
    font_scope: FontScope,
    raster: GlyphVariant,
    distance: bool,
    mtsdf: bool,
}

type IconVariant = (IconId, u32);

#[derive(Debug, Default)]
pub(crate) struct ClippedInk {
    bounds: FxHashMap<Variant, Rect>,
    glyphs_in_draw: usize,
    empty_positions: Vec<u64>,
    distance_field_mode: DistanceFieldMode,
    pub(crate) position: Option<usize>,
}

impl ClippedInk {
    pub(crate) fn new(distance_field_mode: DistanceFieldMode) -> Self {
        Self {
            distance_field_mode,
            ..Self::default()
        }
    }

    fn is_empty_at_position(&self) -> bool {
        self.position.is_some_and(|index| {
            self.empty_positions
                .get(index / 64)
                .is_some_and(|word| word & (1 << (index % 64)) != 0)
        })
    }

    fn remember_empty_position(&mut self) {
        if let Some(index) = self.position {
            let word = index / 64;
            if self.empty_positions.len() <= word {
                self.empty_positions.resize(word + 1, 0);
            }
            self.empty_positions[word] |= 1 << (index % 64);
        }
    }

    pub(crate) fn note_run(&mut self, glyph_count: usize) {
        self.glyphs_in_draw = self.glyphs_in_draw.saturating_add(glyph_count);
    }
}

#[derive(Debug, Default)]
pub(crate) struct GlyphInkCache {
    source: Option<(u64, FontScope, u64)>,
    empty_source: Option<(AtlasRasterSource, u64, u64)>,
    pub(crate) public: ClippedInk,
    pub(crate) private: ClippedInk,
    pub(crate) icons: IconRasterCursor,
}

impl GlyphInkCache {
    pub(crate) fn set_distance_field_mode(&mut self, mode: DistanceFieldMode) -> bool {
        self.private.distance_field_mode = mode;
        std::mem::replace(&mut self.public.distance_field_mode, mode) != mode
    }

    pub(crate) fn begin_frame(
        &mut self,
        raster_source: AtlasRasterSource,
        atlas_revision: u64,
        private_revision: u64,
    ) {
        let draw = raster_source.draw_list;
        let empty_source = (raster_source, atlas_revision, private_revision);
        if self.empty_source.replace(empty_source) != Some(empty_source) {
            // One bit per visited draw position survives the atlas-wide empty FIFO.
            // A changed draw snapshot or raster context invalidates these results.
            for ink in [&mut self.public, &mut self.private] {
                ink.empty_positions.clear();
            }
        }
        let source = (draw.id, draw.font_scope, atlas_revision);
        let same_source = self.source.replace(source) == Some(source);
        if !same_source {
            self.icons = IconRasterCursor::default();
        }
        // Re-extraction can change the revision on every retry. Keep room for one
        // measurement per glyph in each atlas, including on a large static draw.
        for ink in [&mut self.public, &mut self.private] {
            let limit = std::mem::take(&mut ink.glyphs_in_draw).max(RETAINED_CLIPPED_INK);
            if !same_source || ink.bounds.len() > limit {
                ink.bounds.clear();
                ink.bounds.shrink_to(RETAINED_CLIPPED_INK);
            }
        }
    }
}

impl Variant {
    fn unhinted(self) -> Self {
        Self {
            raster: self.raster.unhinted(),
            ..self
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Tile {
    pub page: u32,
    pub array_layer: u32,
    pub mask: GlyphMaskMeta,
    pub texels: [u32; 2],
    pub bounds: Rect,
    hint_independent: bool,
    slot: Slot,
    used: u64,
    reused: bool,
}

impl Tile {
    fn touch(&mut self, serial: u64) -> Self {
        self.reused |= self.used != serial;
        self.used = serial;
        *self
    }

    fn hot(self, last_collection: u64) -> bool {
        self.reused && self.used >= last_collection
    }

    fn placed(self, placement: GlyphPlacement) -> Self {
        let [min, max] = self.texels.map(|word| [word & 0xffff, word >> 16]);
        let extent = [max[0] - min[0], max[1] - min[1]];
        Self {
            mask: placement
                .mask_meta(self.mask.kind(), self.bounds, extent)
                .with_multi_channel_distance(self.mask.is_multi_channel_distance()),
            bounds: placement.bounds(self.bounds),
            ..self
        }
    }
}

/// Prepared states and recorded passes independently retain their tiles.
#[derive(Debug, Default)]
pub(crate) struct GlyphPins {
    pub pages: Vec<GlyphPagePin>,
    retired: AtomicBool,
    prepared: AtomicBool,
}

#[derive(Debug)]
pub(crate) struct GlyphPagePin {
    index: usize,
    page: Arc<page::PageLease>,
    retire_pages: Arc<AtomicBool>,
}

impl GlyphPins {
    pub fn mark_prepared(&mut self) {
        for pin in &self.pages {
            pin.page.acquire_prepared();
        }
        *self.prepared.get_mut() = true;
    }

    pub fn release_prepared(&self) {
        if self.prepared.swap(false, Ordering::Relaxed) {
            for pin in &self.pages {
                pin.page.release_prepared();
            }
        }
    }

    pub fn suspend_prepared(&self) -> bool {
        if self.prepared.swap(false, Ordering::Relaxed) {
            for pin in &self.pages {
                pin.page.release_prepared();
            }
            true
        } else {
            false
        }
    }

    pub fn restore_prepared(&self) {
        if !self.prepared.swap(true, Ordering::Relaxed) {
            for pin in &self.pages {
                pin.page.acquire_prepared();
            }
        }
    }

    pub fn retire(&self) {
        self.release_prepared();
        for pin in &self.pages {
            pin.page.retire();
        }
        self.retired.store(true, Ordering::Relaxed);
    }
}

impl Drop for GlyphPins {
    fn drop(&mut self) {
        if self.retired.load(Ordering::Relaxed) {
            for GlyphPagePin {
                page, retire_pages, ..
            } in self.pages.drain(..)
            {
                drop(page);
                retire_pages.store(true, Ordering::Release);
            }
        }
    }
}

pub(crate) struct GlyphAtlas {
    entries: FxHashMap<Variant, Tile>,
    icons: FxHashMap<IconVariant, Tile>,
    icon_rasterizer: IconRasterizer,
    empty: FxHashSet<Variant>,
    empty_order: VecDeque<Variant>,
    empty_icons: FxHashSet<IconVariant>,
    empty_icon_order: VecDeque<IconVariant>,
    icon_tile_revision: u64,
    pages: Vec<Option<Page>>,
    retired_pages: Vec<(Weak<page::PageLease>, u64)>,
    superseded_pins: Vec<Weak<page::PageLease>>,
    budget: GlyphAtlasBudget,
    retire_pages: Arc<AtomicBool>,
    budget_pending: bool,
    serial: u64,
    revision: u64,
    pub(crate) rasterizations: u32,
    pub(crate) deferred: u32,
    pub(crate) pressure: GlyphAtlasPressure,
    pub(crate) evictions: u32,
    pub(crate) reclaimed_tiles: u32,
    recent_pages: [Option<usize>; PageKind::COUNT],
    pub(crate) max_new_glyphs: u32,
    pub(crate) max_evictions: u32,
    pub(crate) max_page_extent: u32,
    pub(crate) append_pages: Option<[Option<usize>; PageKind::FAMILIES]>,
    rasterizer: GlyphRasterizer,
    distance_field: edt::DistanceField,
    scratch: RasterImage,
    layout: wgpu::BindGroupLayout,
    sdf_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl fmt::Debug for GlyphAtlas {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GlyphAtlas")
            .field("entries", &self.entries.len())
            .field("pages", &self.page_count())
            .field("budget", &self.budget)
            .field("serial", &self.serial)
            .finish_non_exhaustive()
    }
}

impl GlyphAtlas {
    pub fn new(
        layout: &wgpu::BindGroupLayout,
        sdf_layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
    ) -> Self {
        Self {
            entries: FxHashMap::default(),
            icons: FxHashMap::default(),
            icon_rasterizer: IconRasterizer::default(),
            empty: FxHashSet::default(),
            empty_order: VecDeque::new(),
            empty_icons: FxHashSet::default(),
            empty_icon_order: VecDeque::new(),
            icon_tile_revision: 0,
            pages: Vec::new(),
            retired_pages: Vec::new(),
            superseded_pins: Vec::new(),
            budget: GlyphAtlasBudget::default(),
            retire_pages: Arc::default(),
            budget_pending: false,
            serial: 0,
            revision: 0,
            rasterizations: 0,
            deferred: 0,
            pressure: GlyphAtlasPressure::None,
            evictions: 0,
            reclaimed_tiles: 0,
            recent_pages: [None; PageKind::COUNT],
            max_new_glyphs: DEFAULT_NEW_GLYPHS,
            max_evictions: DEFAULT_MAX_EVICTIONS,
            max_page_extent: PAGE_SIZE,
            append_pages: None,
            rasterizer: GlyphRasterizer::default(),
            distance_field: edt::DistanceField::default(),
            scratch: RasterImage::new(),
            layout: layout.clone(),
            sdf_layout: sdf_layout.clone(),
            sampler: sampler.clone(),
        }
    }

    pub fn begin_frame(&mut self) {
        self.serial += 1;
        self.rasterizations = 0;
        self.deferred = 0;
        self.pressure = GlyphAtlasPressure::None;
        self.evictions = 0;
        self.reclaimed_tiles = 0;
        self.recent_pages.fill(None);
        self.superseded_pins.clear();
    }

    pub fn touch_pinned_pages(&mut self, pins: &[GlyphPagePin]) {
        for pin in pins {
            if Arc::ptr_eq(&self.retire_pages, &pin.retire_pages)
                && let Some(Some(page)) = self.pages.get_mut(pin.index)
                && Arc::ptr_eq(&page.pin, &pin.page)
            {
                page.used = self.serial;
                page.pin.reuse();
            }
        }
    }

    pub(super) fn request_raster(&mut self) -> bool {
        if self.rasterizations >= self.max_new_glyphs {
            self.defer(GlyphAtlasPressure::WorkQuota);
            return false;
        }
        self.rasterizations += 1;
        true
    }

    fn defer(&mut self, pressure: GlyphAtlasPressure) {
        self.deferred = self.deferred.saturating_add(1);
        self.pressure = self.pressure.max(pressure);
    }

    pub fn clear(&mut self) {
        self.revision += 1;
        self.entries.clear();
        self.recent_pages.fill(None);
        self.icons.clear();
        self.empty.clear();
        self.empty_order.clear();
        self.empty_icons.clear();
        self.empty_icon_order.clear();
        self.icon_tile_revision = self.icon_tile_revision.wrapping_add(1);
        if let Some(pages) = &mut self.append_pages {
            pages.fill(None);
        }
        self.rasterizer = GlyphRasterizer::default();
        self.superseded_pins.clear();
        self.release_retired_pages();
        // Prepared bindings own the textures. Keep charging their leases after cache invalidation.
        self.retired_pages
            .extend(self.pages.drain(..).flatten().filter_map(|page| {
                page.is_pinned()
                    .then(|| (Arc::downgrade(&page.pin), page.byte_len()))
            }));
    }

    pub fn set_budget(&mut self, budget: GlyphAtlasBudget) {
        self.budget = budget;
        self.trim_to_budget();
    }

    pub(crate) fn invalidate_distance_fields(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.release_retired_pages();
        for index in 0..self.pages.len() {
            let Some(page) = self.pages[index]
                .as_ref()
                .filter(|page| page.kind.is_distance())
            else {
                continue;
            };
            if page.is_pinned() {
                self.retired_pages
                    .push((Arc::downgrade(&page.pin), page.byte_len()));
            }
            self.remove_page(index);
        }
        self.trim_page_slots();
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn page_count(&self) -> usize {
        self.pages.iter().flatten().count()
    }

    pub fn collect_retired_pages(&mut self) {
        self.release_retired_pages();
    }

    pub fn needs_trim(&self) -> bool {
        self.budget_pending || self.retire_pages.load(Ordering::Acquire)
    }

    pub fn reclaim_unused_pages(&mut self) -> usize {
        self.release_retired_pages();
        let mut reclaimed = 0;
        for index in 0..self.pages.len() {
            if self.pages[index]
                .as_ref()
                .is_some_and(|page| !page.is_pinned())
            {
                self.remove_page(index);
                reclaimed += 1;
            }
        }
        self.trim_page_slots();
        reclaimed
    }

    pub(crate) fn set_superseded_pins(&mut self, pins: &[GlyphPagePin]) {
        self.superseded_pins.clear();
        for pin in pins {
            if Arc::ptr_eq(&self.retire_pages, &pin.retire_pages) {
                self.superseded_pins.push(Arc::downgrade(&pin.page));
            }
        }
    }

    pub(crate) fn clear_superseded_pins(&mut self) {
        self.superseded_pins.clear();
    }

    fn retired_pin_external_strong_count(&self, pin: &Weak<page::PageLease>) -> usize {
        let owned = self
            .superseded_pins
            .iter()
            .filter(|superseded| Weak::ptr_eq(superseded, pin))
            .count();
        pin.strong_count().saturating_sub(owned)
    }

    fn release_retired_pages(&mut self) {
        self.retired_pages
            .retain(|(pin, _)| pin.strong_count() != 0);
    }

    pub(crate) fn usage(&self) -> (usize, u64) {
        let (retired_pages, retired_bytes) = self.retired_pages.iter().fold(
            (0_usize, 0_u64),
            |(pages, bytes), (pin, page_bytes)| {
                if self.retired_pin_external_strong_count(pin) != 0 {
                    (pages + 1, bytes + *page_bytes)
                } else {
                    (pages, bytes)
                }
            },
        );
        self.pages
            .iter()
            .flatten()
            .fold((retired_pages, retired_bytes), |(pages, bytes), page| {
                (pages + 1, bytes + page.byte_len())
            })
    }

    fn exceeds_budget(&self, pages: usize, bytes: u64) -> bool {
        pages > self.budget.max_pages || bytes > self.budget.max_bytes
    }

    pub(crate) fn trim_to_budget(&mut self) {
        self.release_retired_pages();
        let (mut pages, mut bytes) = self.usage();
        while self.exceeds_budget(pages, bytes) {
            let Some((index, page)) = self.oldest_page(|page| !page.is_pinned()) else {
                break;
            };
            bytes -= page.byte_len();
            pages -= 1;
            self.remove_page(index);
        }
        self.budget_pending = self.exceeds_budget(pages, bytes);
        self.trim_page_slots();
    }

    pub fn trim_after_prepare(&mut self) {
        self.release_retired_pages();
        let (mut pages, mut bytes) = self.usage();
        let retire = self.retire_pages.swap(false, Ordering::AcqRel);
        while self.evictions < self.max_evictions {
            let over_budget = self.exceeds_budget(pages, bytes);
            let Some((index, page)) = self.oldest_page(|page| {
                page.is_cold(self.serial) && (over_budget || (retire && page.pin.is_retired()))
            }) else {
                break;
            };
            pages -= 1;
            bytes -= page.byte_len();
            self.remove_page(index);
            self.evictions += 1;
        }
        self.budget_pending = self.exceeds_budget(pages, bytes);
        if retire
            && self
                .pages
                .iter()
                .flatten()
                .any(|page| page.pin.is_retired())
        {
            self.retire_pages.store(true, Ordering::Release);
        }
        self.trim_page_slots();
    }

    fn oldest_page(&self, eligible: impl Fn(&Page) -> bool) -> Option<(usize, &Page)> {
        self.pages
            .iter()
            .enumerate()
            .filter_map(|(index, page)| Some((index, page.as_ref()?)))
            .filter(|(_, page)| eligible(page))
            .min_by_key(|(_, page)| page.used)
    }

    fn remove_page(&mut self, index: usize) {
        let Some(page) = self.forget_page_tiles(index) else {
            return;
        };
        let kind = page.kind;
        if self.recent_pages[kind as usize] == Some(index) {
            self.recent_pages[kind as usize] = None;
        }
        let append_index = kind.append_index();
        if let Some(active) = &mut self.append_pages
            && active[append_index] == Some(index)
        {
            active[append_index] = None;
        }
        self.pages[index] = None;
    }

    fn forget_page_tiles(&mut self, index: usize) -> Option<&mut Page> {
        let page = self.pages.get_mut(index)?.as_mut()?;
        for key in page.glyphs.drain(..) {
            if self
                .entries
                .get(&key)
                .is_some_and(|tile| tile.page as usize == index)
            {
                self.entries.remove(&key);
            }
        }
        if !page.icons.is_empty() {
            self.icon_tile_revision = self.icon_tile_revision.wrapping_add(1);
        }
        for key in page.icons.drain(..) {
            if self
                .icons
                .get(&key)
                .is_some_and(|tile| tile.page as usize == index)
            {
                self.icons.remove(&key);
            }
        }
        Some(page)
    }

    fn recycle_page(&mut self, index: usize, size: Size) -> Option<(u32, Slot)> {
        let page = self.pages[index].as_mut()?;
        debug_assert!(page.is_cold(self.serial));
        let icons = page.icons.len();
        let reclaimed = page.reclaim_tiles(index as u32, &mut self.entries, &mut self.icons);
        if page.icons.len() != icons {
            self.icon_tile_revision = self.icon_tile_revision.wrapping_add(1);
        }
        if reclaimed != 0
            && (!page.glyphs.is_empty() || !page.icons.is_empty())
            && let Some(allocation) = page.allocate(size)
        {
            page.speculatively_kept_serial = self.serial;
            self.reclaimed_tiles = self.reclaimed_tiles.saturating_add(reclaimed as u32);
            return Some(allocation);
        }
        // An empty page, pending writes or fragmentation calls for a clean repack.
        let page = self.forget_page_tiles(index)?;
        page.reset();
        page.allocate(size)
    }

    fn reclaim_speculative_page(
        &mut self,
        size: Size,
        kind: PageKind,
        append_page: Option<Option<usize>>,
    ) -> Option<(usize, u32, Slot)> {
        for index in 0..self.pages.len() {
            if !append_page.is_none_or(|active| active == Some(index)) {
                continue;
            }
            let Some(page) = self.pages[index].as_mut() else {
                continue;
            };
            if page.kind != kind || page.speculatively_kept_serial != self.serial {
                continue;
            }
            let icons = page.icons.len();
            let reclaimed = page.reclaim_speculative_tiles(
                index as u32,
                self.serial,
                &mut self.entries,
                &mut self.icons,
            );
            if page.icons.len() != icons {
                self.icon_tile_revision = self.icon_tile_revision.wrapping_add(1);
            }
            if reclaimed != 0 {
                self.reclaimed_tiles = self.reclaimed_tiles.saturating_add(reclaimed as u32);
                if let Some((layer, slot)) = page.allocate(size) {
                    return Some((index, layer, slot));
                }
            }
        }
        None
    }

    fn trim_page_slots(&mut self) {
        while self.pages.last().is_some_and(Option::is_none) {
            self.pages.pop();
        }
    }

    pub fn binding(&self, page: u32) -> Option<(&wgpu::BindGroup, bool)> {
        let page = self.pages.get(page as usize)?.as_ref()?;
        Some((page.binding()?, page.kind.is_distance()))
    }

    pub fn tile<'a>(
        &mut self,
        device: &wgpu::Device,
        (font_scope, glyph, stroke_width): (FontScope, PositionedGlyph, f32),
        (raster, distance, snap): (GlyphRaster, GlyphDistance, fret_render::SnapMode),
        fonts: &impl Fn(u32) -> Option<FontSource<'a>>,
        (pins, ink): (&mut Vec<GlyphPagePin>, &mut ClippedInk),
        mut visible: impl FnMut(Rect) -> bool,
    ) -> Result<Option<Tile>, RenderError> {
        let size_px_q4 = glyph.key.size_px_q4;
        if size_px_q4 == 0 || ink.is_empty_at_position() {
            return Ok(None);
        }
        let ppem = distance.nominal_ppem(raster, size_px_q4);
        let nominal = ppem.map_or(raster, |ppem| GlyphRaster {
            zoom: ppem * 16.0 / f32::from(size_px_q4),
            snap: false,
            ..raster
        });
        let Some(mut placement) = nominal.placement_with_snap(glyph, stroke_width, snap) else {
            return Ok(None);
        };
        let mut variant = Variant {
            font_scope,
            raster: placement.variant,
            distance: ppem.is_some(),
            mtsdf: ppem.is_some() && ink.distance_field_mode == DistanceFieldMode::Mtsdf,
        };
        if let Some(tile) = self.cached_tile(variant) {
            return Ok(self.visible_tile(tile, placement, pins, visible));
        }
        let projected = ppem
            .and_then(|_| raster.placement_with_snap(glyph, stroke_width, snap))
            .map(|projected| {
                (
                    projected,
                    Variant {
                        raster: projected.variant,
                        distance: false,
                        mtsdf: false,
                        ..variant
                    },
                )
            });
        if let Some((projected, projected_variant)) = projected
            && let Some(tile) = self.cached_tile(projected_variant)
            && tile.mask.kind() == GlyphMaskKind::ColorBitmap
        {
            return Ok(self.visible_tile(tile, projected, pins, visible));
        }
        if self.skip_raster(variant, placement, ink, &mut visible) {
            return Ok(None);
        }
        let key = variant.raster.glyph;
        let Some(source) = fonts(key.font_id) else {
            // With no face to query, keep a generous margin around a potentially visible pen.
            let margin =
                f32::from(key.size_px_q4) / 4.0 + f32::from(variant.raster.stroke_q4) / 32.0 + 2.0;
            return if visible(placement.bounds(Rect::new(
                -margin,
                -margin,
                2.0 * margin,
                2.0 * margin,
            ))) {
                Err(RenderError::MissingFont(key.font_id))
            } else {
                Ok(None)
            };
        };
        if let Some((projected, projected_variant)) = projected
            && projected.variant.stroke_q4 == 0
            && GlyphRasterizer::has_color_source(source, projected.variant.glyph)
        {
            variant = projected_variant;
            placement = projected;
            if self.skip_raster(variant, placement, ink, &mut visible) {
                return Ok(None);
            }
        }
        let mut visible = |bounds| visible(placement.bounds(bounds));
        let pen_clipped = !visible(Rect::new(0.0, 0.0, 1.0, 1.0));
        let Some(tile) = self.rasterize(device, variant, source, pen_clipped, ink, visible)? else {
            return Ok(None);
        };
        self.pin(tile, pins);
        let key = if tile.hint_independent {
            variant.unhinted()
        } else {
            variant
        };
        match self.entries.insert(key, tile) {
            None => {
                if let Some(Some(page)) = self.pages.get_mut(tile.page as usize) {
                    page.glyphs.push(key);
                }
            }
            Some(old) if old.page != tile.page => {
                if let Some(Some(old_page)) = self.pages.get_mut(old.page as usize)
                    && let Some(pos) = old_page.glyphs.iter().position(|entry| entry == &key)
                {
                    old_page.glyphs.swap_remove(pos);
                }
                if let Some(Some(page)) = self.pages.get_mut(tile.page as usize) {
                    page.glyphs.push(key);
                }
            }
            Some(_) => {}
        }
        Ok(Some(tile.placed(placement)))
    }

    fn cached_tile(&mut self, variant: Variant) -> Option<Tile> {
        if let Some(tile) = self.entries.get_mut(&variant) {
            return Some(tile.touch(self.serial));
        }
        self.entries
            .get_mut(&variant.unhinted())
            .filter(|tile| tile.hint_independent)
            .map(|tile| tile.touch(self.serial))
    }

    fn visible_tile(
        &mut self,
        tile: Tile,
        placement: GlyphPlacement,
        pins: &mut Vec<GlyphPagePin>,
        visible: impl FnOnce(Rect) -> bool,
    ) -> Option<Tile> {
        let tile = tile.placed(placement);
        visible(tile.bounds).then(|| {
            self.pin(tile, pins);
            tile
        })
    }

    fn skip_raster(
        &self,
        variant: Variant,
        placement: GlyphPlacement,
        ink: &mut ClippedInk,
        visible: &mut impl FnMut(Rect) -> bool,
    ) -> bool {
        if self.empty.contains(&variant) {
            ink.remember_empty_position();
            return true;
        }
        ink.bounds
            .get(&variant)
            .is_some_and(|&ink| !visible(placement.bounds(ink)))
    }

    fn pin(&mut self, tile: Tile, pins: &mut Vec<GlyphPagePin>) {
        let index = tile.page as usize;
        if let Some(Some(page)) = self.pages.get_mut(index) {
            self.recent_pages[page.kind as usize] = Some(index);
            let Some(page) = page.touch(self.serial) else {
                return;
            };
            pins.push(GlyphPagePin {
                index,
                page,
                retire_pages: Arc::clone(&self.retire_pages),
            });
        }
    }

    fn rasterize(
        &mut self,
        device: &wgpu::Device,
        variant: Variant,
        source: FontSource<'_>,
        pen_clipped: bool,
        ink: &mut ClippedInk,
        mut visible: impl FnMut(Rect) -> bool,
    ) -> Result<Option<Tile>, RenderError> {
        let extent = PAGE_SIZE.min(device.limits().max_texture_dimension_2d);
        if extent <= 2 * PADDING {
            return Ok(None);
        }
        let usable = extent - 2 * PADDING;
        let distance_kind = if variant.mtsdf {
            PageKind::DistanceMtsdf
        } else {
            PageKind::Distance
        };
        let vector_extent = if variant.mtsdf {
            self.page_extent(device, distance_kind)
                .saturating_sub(2 * PADDING)
        } else {
            0
        };
        if !self.request_raster() {
            return Ok(None);
        }
        let mut scaler = self
            .rasterizer
            .scale(variant.font_scope, source, variant.raster, usable)
            .ok_or(RenderError::InvalidFont(variant.raster.glyph.font_id))?;
        if pen_clipped && !scaler.ink_may_reach_clip(&mut visible) {
            self.rasterizations -= 1;
            return Ok(None);
        }
        let vector = if vector_extent > 2 * edt::SPREAD {
            scaler.rasterize_mtsdf(edt::SPREAD, vector_extent, &mut self.scratch)
        } else {
            None
        };
        let Some(bitmap) = vector.or_else(|| scaler.render_into(&mut self.scratch)) else {
            // A clipped pen can reach rasterization to check for ink overhang.
            // Admit an empty cache entry only when the pen itself reaches the clip.
            ink.remember_empty_position();
            if !pen_clipped && self.empty.insert(variant) {
                if self.empty_order.len() == MAX_EMPTY_GLYPHS
                    && let Some(oldest) = self.empty_order.pop_front()
                {
                    self.empty.remove(&oldest);
                }
                self.empty_order.push_back(variant);
            }
            return Ok(None);
        };
        let mut bounds = bitmap.bounds;
        if !visible(bounds) {
            // Reuse the measured ink at new pen positions without decoding a clipped bitmap again.
            ink.bounds.insert(variant, bounds);
            return Ok(None);
        }
        if bitmap.hint_independent
            && let Some(tile) = self.entries.get_mut(&variant.unhinted())
        {
            tile.hint_independent = true;
            return Ok(Some(tile.touch(self.serial)));
        }
        let mask_kind = if vector.is_none() && self.scratch.content == RasterContent::Color {
            GlyphMaskKind::ColorBitmap
        } else {
            GlyphMaskKind::MonochromeText
        };
        let mut kind = if mask_kind == GlyphMaskKind::ColorBitmap {
            PageKind::Color
        } else if variant.distance && bitmap.outline {
            distance_kind
        } else {
            PageKind::Coverage
        };
        if kind.is_distance() && self.page_extent(device, kind) <= 2 * (PADDING + edt::SPREAD) {
            kind = PageKind::Coverage;
        }
        let extent = self.page_extent(device, kind);
        let usable = if extent > 2 * PADDING {
            extent - 2 * PADDING
        } else {
            return Err(RenderError::GlyphAtlasFull);
        };
        if vector.is_some() {
            debug_assert_eq!(kind, PageKind::DistanceMtsdf);
        } else if kind.is_distance() {
            fit_image(&mut self.scratch, usable - 2 * edt::SPREAD);
            let pad_x = edt::SPREAD as f32 * bounds.width / self.scratch.placement.width as f32;
            let pad_y = edt::SPREAD as f32 * bounds.height / self.scratch.placement.height as f32;
            bounds = Rect::new(
                bounds.x - pad_x,
                bounds.y - pad_y,
                bounds.width + 2.0 * pad_x,
                bounds.height + 2.0 * pad_y,
            );
            self.distance_field.encode(&mut self.scratch, variant.mtsdf);
        } else {
            fit_image(&mut self.scratch, usable);
        }
        self.store_image(device, extent, kind, mask_kind, bounds)
            .map(|tile| {
                tile.map(|tile| Tile {
                    hint_independent: bitmap.hint_independent,
                    ..tile
                })
            })
    }

    fn store_image(
        &mut self,
        device: &wgpu::Device,
        extent: u32,
        kind: PageKind,
        mask_kind: GlyphMaskKind,
        bounds: Rect,
    ) -> Result<Option<Tile>, RenderError> {
        let placement = self.scratch.placement;
        let size = size2(
            (placement.width + 2 * PADDING) as i32,
            (placement.height + 2 * PADDING) as i32,
        );
        let Some((page, array_layer, allocation)) = self.allocate(device, extent, size, kind)?
        else {
            return Ok(None);
        };
        let [x, y] = allocation.origin.map(u32::from);
        let texels = self
            .pages
            .get_mut(page)
            .and_then(Option::as_mut)
            .ok_or(RenderError::GlyphAtlasFull)?
            .write([x, y, array_layer], &self.scratch);
        Ok(Some(Tile {
            page: page as u32,
            array_layer,
            mask: GlyphMaskMeta::new(mask_kind, u16::MAX, false)
                .with_multi_channel_distance(kind == PageKind::DistanceMtsdf),
            texels,
            bounds,
            hint_independent: true,
            slot: allocation,
            used: self.serial,
            reused: false,
        }))
    }

    fn max_page_extent_for(&self, device: &wgpu::Device, kind: PageKind) -> u32 {
        let bound = if kind.is_distance() {
            512
        } else {
            self.max_page_extent
        };
        device.limits().max_texture_dimension_2d.min(bound)
    }

    fn page_extent(&self, device: &wgpu::Device, kind: PageKind) -> u32 {
        self.max_page_extent_for(device, kind).min(extent_for_bytes(
            self.budget.max_bytes,
            kind,
            device,
        ))
    }

    fn allocate(
        &mut self,
        device: &wgpu::Device,
        extent: u32,
        size: Size,
        kind: PageKind,
    ) -> Result<Option<(usize, u32, Slot)>, RenderError> {
        let append_index = kind.append_index();
        let append_page = self.append_pages.map(|pages| pages[append_index]);
        // Continue a run on its most recently sampled page before first-fit,
        // while honoring the active sandbox append-page restriction.
        if let Some(index) = self.recent_pages[kind as usize]
            && append_page.is_none_or(|active| active == Some(index))
            && let Some(page) = self.pages.get_mut(index).and_then(Option::as_mut)
            && page.kind == kind
            && let Some((layer, slot)) = page.allocate(size)
        {
            return Ok(Some((index, layer, slot)));
        }
        for (index, page) in self
            .pages
            .iter_mut()
            .enumerate()
            .filter_map(|(i, slot)| Some((i, slot.as_mut()?)))
        {
            if append_page.is_none_or(|active| active == Some(index))
                && page.kind == kind
                && let Some((layer, allocation)) = page.allocate(size)
            {
                return Ok(Some((index, layer, allocation)));
            }
        }
        self.release_retired_pages();
        let (mut pages, mut bytes) = self.usage();
        let min_extent = size.width.max(size.height) as u32;
        let layers = kind.layers(device);
        let new_page_bytes = kind.page_bytes(min_extent, layers);
        let max_extent = self.max_page_extent_for(device, kind);
        let can_reserve_full_page = kind.page_bytes(max_extent, layers) <= self.page_byte_share();
        let (initial_extent, grow_needed_bytes) = loop {
            let remaining = self.budget.max_bytes.saturating_sub(bytes);
            let can_add_page = pages < self.budget.max_pages
                && min_extent <= extent
                && new_page_bytes <= remaining;
            let mut grow_needed_bytes = None;
            for (index, page) in self
                .pages
                .iter_mut()
                .enumerate()
                .filter_map(|(i, slot)| Some((i, slot.as_mut()?)))
            {
                if append_page.is_none_or(|active| active == Some(index))
                    && page.kind == kind
                    && (page.used == 0 || page.used == self.serial)
                {
                    let has_spare_slot = pages.saturating_add(1) < self.budget.max_pages;
                    let growth_budget = if can_add_page && has_spare_slot && !can_reserve_full_page
                    {
                        // When another slot remains, prefer the smaller allocation.
                        // Keep the last slot available for formats that need their own page.
                        new_page_bytes
                    } else {
                        remaining
                    };
                    match page.grow_for(size, max_extent, growth_budget) {
                        GrowOutcome::Allocated(layer, allocation) => {
                            return Ok(Some((index, layer, allocation)));
                        }
                        GrowOutcome::OverBudget(delta) => {
                            grow_needed_bytes = Some(
                                grow_needed_bytes.map_or(delta, |current: u64| current.min(delta)),
                            );
                        }
                        GrowOutcome::Full => {}
                    }
                }
            }
            if can_add_page {
                break (min_extent, None);
            }
            if let Some(reclaimed) = self.reclaim_speculative_page(size, kind, append_page) {
                return Ok(Some(reclaimed));
            }
            if self.evictions >= self.max_evictions {
                break (0, grow_needed_bytes);
            }
            let Some((index, page)) = self.oldest_page(|page| page.is_cold(self.serial)) else {
                break (0, grow_needed_bytes);
            };
            if pages <= self.budget.max_pages
                && bytes <= self.budget.max_bytes
                && page.kind == kind
                && page.extent >= min_extent
            {
                // Charge once per recycled page, including partial reclamation.
                let allocation = self.recycle_page(index, size);
                self.evictions += 1;
                if let Some(pages) = &mut self.append_pages {
                    pages[append_index] = Some(index);
                }
                return allocation
                    .map(|(layer, allocation)| Some((index, layer, allocation)))
                    .ok_or(RenderError::GlyphAtlasFull);
            }
            bytes -= page.byte_len();
            pages -= 1;
            self.remove_page(index);
            self.evictions += 1;
        };
        self.trim_page_slots();
        if initial_extent == 0 {
            let pressure = self.allocation_pressure(|pages, bytes| {
                let remaining = self.budget.max_bytes.saturating_sub(bytes);
                grow_needed_bytes.is_some_and(|delta| delta <= remaining)
                    || (pages < self.budget.max_pages
                        && min_extent <= extent
                        && new_page_bytes <= remaining)
            })?;
            self.defer(pressure);
            return Ok(None);
        }
        let mut page = Page::new(initial_extent, kind, layers);
        let (layer, allocation) = page.allocate(size).ok_or(RenderError::GlyphAtlasFull)?;
        let index = self
            .pages
            .iter()
            .position(Option::is_none)
            .unwrap_or(self.pages.len());
        if index == self.pages.len() {
            self.pages.push(Some(page));
        } else {
            self.pages[index] = Some(page);
        }
        if let Some(pages) = &mut self.append_pages {
            pages[append_index] = Some(index);
        }
        Ok(Some((index, layer, allocation)))
    }

    fn allocation_pressure(
        &self,
        fits: impl Fn(usize, u64) -> bool,
    ) -> Result<GlyphAtlasPressure, RenderError> {
        use GlyphAtlasPressure::{AwaitingSubmit, None, PinnedByPeer, WorkQuota};

        // Charge pages used by this frame throughout the retry. Other pages are
        // reclaimable in order of eviction quota, recorded leases, and prepared peers.
        let mut usage = [(0_usize, 0_u64); 4];
        let mut account = |pressure: GlyphAtlasPressure, bytes| {
            let (pages, used_bytes) = &mut usage[pressure as usize];
            *pages += 1;
            *used_bytes += bytes;
        };
        for page in self.pages.iter().flatten() {
            let pressure = if self.max_evictions == 0 || page.used == self.serial {
                None
            } else if page.pin.is_prepared() {
                PinnedByPeer
            } else if page.is_pinned() {
                AwaitingSubmit
            } else {
                WorkQuota
            };
            account(pressure, page.byte_len());
        }
        for (pin, bytes) in &self.retired_pages {
            if self.retired_pin_external_strong_count(pin) == 0 {
                continue;
            }
            let pressure = if pin.upgrade().is_some_and(|pin| pin.is_prepared()) {
                PinnedByPeer
            } else {
                AwaitingSubmit
            };
            account(pressure, *bytes);
        }
        let (mut pages, mut bytes) = usage
            .into_iter()
            .fold((0, 0), |(pages, bytes), (p, b)| (pages + p, bytes + b));
        for pressure in [WorkQuota, AwaitingSubmit, PinnedByPeer] {
            let (reclaimed, released) = usage[pressure as usize];
            pages -= reclaimed;
            bytes -= released;
            if reclaimed != 0 && fits(pages, bytes) {
                return Ok(pressure);
            }
        }
        Err(RenderError::GlyphAtlasFull)
    }

    pub fn flush(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<u64, RenderError> {
        let bytes = self.stage_uploads(device, |texture, extent, stride, bytes| {
            queue.write_texture(
                texture,
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
                extent,
            );
            Ok(())
        })?;
        self.uploads_submitted();
        Ok(bytes)
    }

    pub fn stage_uploads(
        &mut self,
        device: &wgpu::Device,
        mut upload: impl FnMut(
            wgpu::TexelCopyTextureInfo<'_>,
            wgpu::Extent3d,
            u32,
            &[u8],
        ) -> Result<(), RenderError>,
    ) -> Result<u64, RenderError> {
        let (_, mut bytes) = self.usage();
        let share = self.page_byte_share();
        let max_extent = self
            .max_page_extent
            .min(device.limits().max_texture_dimension_2d);
        self.pages
            .iter_mut()
            .flatten()
            .map(|page| {
                // The frame's tiles now have space. Give new pages room for later frames
                // using the budget left over after all of this frame's allocations.
                let old_bytes = page.byte_len();
                let available = self.budget.max_bytes.saturating_sub(bytes - old_bytes);
                page.reserve(max_extent.min(extent_for_bytes(
                    share.min(available),
                    page.kind,
                    device,
                )));
                bytes += page.byte_len() - old_bytes;
                let layout = if page.kind.is_distance() {
                    &self.sdf_layout
                } else {
                    &self.layout
                };
                page.stage(device, layout, &self.sampler, &mut upload)
            })
            .sum()
    }

    pub fn uploads_submitted(&mut self) {
        for page in self.pages.iter_mut().flatten() {
            page.uploads_submitted();
        }
    }

    fn page_byte_share(&self) -> u64 {
        self.budget.max_bytes / self.budget.max_pages.clamp(1, PageKind::FAMILIES) as u64
    }
}

fn extent_for_bytes(bytes: u64, kind: PageKind, device: &wgpu::Device) -> u32 {
    let bound = if kind.is_distance() { 512 } else { PAGE_SIZE };
    (bytes / u64::from(kind.bytes_per_texel() * kind.layers(device)))
        .isqrt()
        .min(u64::from(bound)) as u32
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn eviction_chooses_the_coldest_page_skipping_current_and_pinned_pages() {
    let (adapter, device, _) = crate::renderer::noop_device();
    let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut atlas = renderer.empty_glyph_atlas();
    atlas.set_budget(GlyphAtlasBudget {
        max_pages: 4,
        max_bytes: 4 * 32 * 32,
    });
    for serial in [1, 2, 3, 4] {
        atlas.begin_frame();
        let (index, _, _) = atlas
            .allocate(&device, 32, size2(32, 32), PageKind::Coverage)
            .unwrap()
            .unwrap();
        atlas.pages[index].as_mut().unwrap().used = serial;
    }
    let pinned = atlas.pages[0].as_ref().unwrap().pin.clone();
    atlas.pages[1].as_mut().unwrap().used = atlas.serial;
    atlas.max_evictions = 1;
    let (index, _, _) = atlas
        .allocate(&device, 32, size2(32, 32), PageKind::Coverage)
        .unwrap()
        .unwrap();
    assert_eq!(index, 2);
    atlas.pages[index].as_mut().unwrap().used = atlas.serial;
    assert!(
        atlas
            .allocate(&device, 32, size2(32, 32), PageKind::Coverage)
            .unwrap()
            .is_none()
    );
    assert_eq!(atlas.evictions, 1);
    atlas.max_evictions = DEFAULT_MAX_EVICTIONS;
    assert!(
        atlas
            .allocate(&device, 32, size2(32, 32), PageKind::Coverage)
            .unwrap()
            .is_none()
    );
    assert_eq!(atlas.evictions, 1);
    drop(pinned);
    let (index, _, _) = atlas
        .allocate(&device, 32, size2(32, 32), PageKind::Coverage)
        .unwrap()
        .unwrap();
    assert_eq!(index, 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_render::{DrawList, GlyphKey};
    #[cfg(not(target_arch = "wasm32"))]
    use skrifa::{FontRef, MetadataProvider};

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn increasing_the_byte_budget_is_monotonic_and_preserves_single_page_batching() {
        let (adapter, device, _) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let run = |requests: &[(i32, PageKind)], max_pages: usize, max_bytes: u64| {
            let mut atlas = renderer.empty_glyph_atlas();
            atlas.set_budget(GlyphAtlasBudget {
                max_pages,
                max_bytes,
            });
            atlas.begin_frame();
            for &(side, kind) in requests {
                let extent = atlas.page_extent(&device, kind);
                let allocated = atlas.allocate(&device, extent, size2(side, side), kind);
                match allocated {
                    Ok(Some((index, _, _))) => {
                        atlas.pages[index].as_mut().unwrap().used = atlas.serial;
                    }
                    Ok(None) => panic!("unexpected deferral with no cold pages at {max_bytes} B"),
                    Err(RenderError::GlyphAtlasFull) => return None,
                    Err(other) => panic!("unexpected error at {max_bytes} B: {other}"),
                }
            }
            assert_eq!(atlas.evictions, 0);
            let usage = atlas.usage();
            assert!(usage.0 <= max_pages && usage.1 <= max_bytes);
            Some(usage)
        };

        // Monotonicity across every byte budget including the former non-monotonic
        // thresholds ([26, 26, 27] across 2081..=2704 and [16, 16, 48] at 3071/3072).
        for (requests, max_pages, budgets) in [
            (
                &[
                    (26, PageKind::Coverage),
                    (26, PageKind::Coverage),
                    (27, PageKind::Coverage),
                ][..],
                3,
                vec![2081, 2703, 2704, 3432, 3433, 6240, 6241, 65536],
            ),
            (
                &[
                    (16, PageKind::Coverage),
                    (16, PageKind::Coverage),
                    (48, PageKind::Coverage),
                ][..],
                3,
                vec![2816, 3071, 3072, 3328, 6399, 6400, 65536],
            ),
            (
                &[
                    (16, PageKind::Coverage),
                    (32, PageKind::Color),
                    (16, PageKind::Coverage),
                ][..],
                3,
                vec![4351, 4352, 5119, 5120, 8192, 65536],
            ),
            (
                &[(512, PageKind::Coverage), (513, PageKind::Coverage)][..],
                2,
                vec![
                    512 * 512 + 513 * 513 - 1,
                    512 * 512 + 513 * 513,
                    1024 * 1024,
                    2 * 1024 * 1024,
                ],
            ),
        ] {
            let mut ever_succeeded = false;
            for max_bytes in budgets {
                let result = run(requests, max_pages, max_bytes);
                if ever_succeeded {
                    assert!(
                        result.is_some(),
                        "{requests:?} regressed from Ok to GlyphAtlasFull at {max_bytes} B"
                    );
                }
                ever_succeeded |= result.is_some();
            }
            assert!(ever_succeeded, "{requests:?} never succeeded");
        }

        use PageKind::{Color, Coverage};
        for requests in [
            [(26, Coverage), (26, Coverage), (32, Color)],
            [(26, Coverage), (32, Color), (26, Coverage)],
            [(32, Color), (26, Coverage), (26, Coverage)],
        ] {
            assert_eq!(run(&requests, 2, 8192), Some((2, 6800)), "{requests:?}");
        }

        // Batch preservation: same-kind glyphs in one frame share one page instead of
        // fragmenting across max_pages tiny single-glyph textures.
        let usage = run(
            &[(26, PageKind::Coverage), (26, PageKind::Coverage)],
            GlyphAtlasBudget::default().max_pages,
            GlyphAtlasBudget::default().max_bytes,
        )
        .unwrap();
        assert_eq!(usage.0, 1);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn tight_budgets_fit_demand_sized_pages_in_both_orders() {
        let (adapter, device, queue) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        for (requests, budgets) in [
            (
                [(26, PageKind::Coverage); 2],
                [(2, 1352), (2, 2704), (2, 5408)],
            ),
            (
                [(26, PageKind::Coverage), (802, PageKind::Coverage)],
                [(1, 828 * 828), (1, 1024 * 1024), (2, 1024 * 1024)],
            ),
            (
                [(512, PageKind::Coverage), (513, PageKind::Coverage)],
                [
                    (2, 512 * 512 + 513 * 513),
                    (2, 1024 * 1024),
                    (3, 2 * 1024 * 1024),
                ],
            ),
            (
                [(16, PageKind::Coverage), (32, PageKind::Color)],
                [(2, 16 * 16 + 32 * 32 * 4), (2, 5120), (4, 5120)],
            ),
        ] {
            for (max_pages, max_bytes) in budgets {
                for order in [requests, [requests[1], requests[0]]] {
                    let mut atlas = renderer.empty_glyph_atlas();
                    atlas.set_budget(GlyphAtlasBudget {
                        max_pages,
                        max_bytes,
                    });
                    atlas.begin_frame();
                    for (side, kind) in order {
                        let extent = atlas.page_extent(&device, kind);
                        let (index, _, _) = atlas
                            .allocate(&device, extent, size2(side, side), kind)
                            .unwrap()
                            .unwrap();
                        atlas.pages[index].as_mut().unwrap().used = atlas.serial;
                    }
                    atlas.flush(&device, &queue).unwrap();
                    let (pages, bytes) = atlas.usage();
                    assert!(
                        pages <= max_pages && bytes <= max_bytes,
                        "{order:?}: {pages}/{max_pages} pages and {bytes}/{max_bytes} B"
                    );
                    assert_eq!(atlas.evictions, 0);
                }
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn small_byte_budget_fits_color_and_coverage_glyphs_in_either_order() {
        let (adapter, device, _) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let budget = GlyphAtlasBudget {
            max_pages: 4,
            max_bytes: 4 * 1024 * 1024,
        };
        let sources = [font_test_data::AHEM, font_test_data::CBDT].map(|data| FontSource {
            data,
            index: 0,
            normalized_coords: &[],
            embolden: false,
            skew_degrees: None,
        });
        let glyph = |font_id, ch| PositionedGlyph {
            key: GlyphKey {
                font_id,
                glyph_id: FontRef::from_index(sources[font_id as usize].data, 0)
                    .unwrap()
                    .charmap()
                    .map(ch)
                    .unwrap()
                    .to_u32() as u16,
                size_px_q4: 24 * 16,
            },
            x: 8.0,
            y: 32.0,
        };
        let text = (glyph(0, 'A'), GlyphMaskKind::MonochromeText);
        let emoji = (glyph(1, '😀'), GlyphMaskKind::ColorBitmap);
        let raster = GlyphRaster::screen(1.0, fret_render::Affine2d::IDENTITY).unwrap();

        let usage = [[emoji, text], [text, emoji]].map(|order| {
            let mut atlas = renderer.empty_glyph_atlas();
            atlas.set_budget(budget);
            atlas.begin_frame();
            let mut pins = Vec::new();
            let mut ink = ClippedInk::default();
            for (glyph, mask_kind) in order {
                let tile = atlas
                    .tile(
                        &device,
                        (FontScope::new(1, 0), glyph, 0.0),
                        (raster, GlyphDistance::Upright, fret_render::SnapMode::Pixel),
                        &|font_id| sources.get(font_id as usize).copied(),
                        (&mut pins, &mut ink),
                        |_| true,
                    )
                    .unwrap()
                    .unwrap();
                assert_eq!(tile.mask.kind(), mask_kind);
            }
            assert_eq!(pins.len(), 2);
            assert_eq!(
                (atlas.rasterizations, atlas.deferred, atlas.evictions),
                (2, 0, 0)
            );
            let (pages, bytes) = atlas.usage();
            assert_eq!(pages, 2);
            assert!(bytes <= budget.max_bytes);
            bytes
        });
        assert_eq!(usage[0], usage[1]);
    }

    #[test]
    fn reextracted_draw_retains_ink_within_each_atlas_working_set() {
        let mut list = DrawList::new();
        let key = list.cache_key();
        let mut cache = GlyphInkCache::default();
        let source = |draw_list| AtlasRasterSource {
            draw_list,
            logical_size: (128.0, 128.0),
            scale: 1.0,
            world_space: false,
            pixel_extent: [128, 128],
        };
        cache.begin_frame(source(key), 0, 0);
        let count = RETAINED_CLIPPED_INK + 1;
        cache.public.note_run(count);
        cache.private.note_run(1);
        for glyph_id in 0..count as u16 {
            let variant = Variant {
                font_scope: key.font_scope,
                raster: GlyphVariant {
                    glyph: GlyphKey {
                        glyph_id,
                        size_px_q4: 48 * 16,
                        ..Default::default()
                    },
                    stroke_q4: 0,
                    subpixel_x: 0,
                    hint_mode: false,
                },
                distance: false,
                mtsdf: false,
            };
            let bounds = Rect::new(0.0, 0.0, 9.0, 9.0);
            cache.public.bounds.insert(variant, bounds);
            cache.private.bounds.insert(variant, bounds);
        }

        list.clear();
        assert_ne!(key.revision, list.cache_key().revision);
        cache.begin_frame(source(list.cache_key()), 0, 0);
        assert_eq!(cache.public.bounds.len(), count);
        assert!(cache.private.bounds.is_empty());
    }

    #[test]
    fn recent_pages_honors_append_page_and_remove_page_clears_index() {
        let (adapter, device, _) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        for kind in [PageKind::Coverage, PageKind::DistanceMtsdf] {
            let mut atlas = renderer.empty_glyph_atlas();
            let layers = kind.layers(&device);
            atlas.set_budget(GlyphAtlasBudget {
                max_pages: 2,
                max_bytes: 2 * kind.page_bytes(64, layers),
            });
            atlas.append_pages = Some([None; PageKind::FAMILIES]);
            atlas.begin_frame();

            let (p0, _, _) = atlas
                .allocate(&device, 64, size2(32, 32), kind)
                .unwrap()
                .unwrap();
            assert_eq!(p0, 0);
            let append_index = kind.append_index();
            assert_eq!(atlas.append_pages.unwrap()[append_index], Some(0));
            let mut page1 = Page::new(64, kind, layers);
            let _ = page1.allocate(size2(16, 16));
            atlas.pages.push(Some(page1));
            atlas.append_pages.as_mut().unwrap()[append_index] = Some(1);
            atlas.recent_pages[kind as usize] = Some(0);

            let (allocated_page, _, _) = atlas
                .allocate(&device, 64, size2(16, 16), kind)
                .unwrap()
                .unwrap();
            assert_eq!(allocated_page, 1, "append page for {kind:?}");

            atlas.recent_pages[kind as usize] = Some(1);
            atlas.remove_page(1);
            assert_eq!(atlas.recent_pages[kind as usize], None);
            assert_eq!(atlas.append_pages.unwrap()[append_index], None);
        }
    }

    #[test]
    fn reclaimed_slot_best_fit_preserves_large_slots_and_reset_shrinks_capacity() {
        let mut page = Page::new(128, PageKind::Coverage, 1);
        let (layer_big, slot_big) = page.allocate(size2(48, 48)).unwrap();
        let (layer_small, slot_small) = page.allocate(size2(12, 12)).unwrap();
        let mut entries = FxHashMap::default();
        let mut icons = FxHashMap::default();
        let make_variant = |glyph_id: u16| Variant {
            font_scope: FontScope::new(1, 0),
            raster: GlyphVariant {
                glyph: GlyphKey {
                    glyph_id,
                    size_px_q4: 16 * 16,
                    ..Default::default()
                },
                stroke_q4: 0,
                subpixel_x: 0,
                hint_mode: false,
            },
            distance: false,
            mtsdf: false,
        };
        let v_big = make_variant(1);
        let v_small = make_variant(2);
        let tile = |layer, slot| Tile {
            page: 0,
            array_layer: layer,
            mask: GlyphMaskMeta::new(GlyphMaskKind::MonochromeText, u16::MAX, false),
            texels: [0, 0],
            bounds: Rect::new(0.0, 0.0, 1.0, 1.0),
            hint_independent: true,
            slot,
            used: 1,
            reused: false,
        };
        entries.insert(v_big, tile(layer_big, slot_big));
        entries.insert(v_small, tile(layer_small, slot_small));
        page.glyphs.extend([v_big, v_small]);
        page.last_collection = 2;
        assert_eq!(page.reclaim_tiles(0, &mut entries, &mut icons), 2);

        // A tiny 8x8 glyph should take the tight 12x12 reclaimed slot, NOT the 48x48 one.
        let (_, picked_tiny) = page.allocate(size2(8, 8)).unwrap();
        assert_eq!(picked_tiny.origin, slot_small.origin);

        // Another tiny 8x8 glyph should allocate fresh space rather than consuming the 48x48 slot.
        let (_, picked_fresh) = page.allocate(size2(8, 8)).unwrap();
        assert_ne!(picked_fresh.origin, slot_big.origin);

        // The 48x48 glyph then reuses the preserved 48x48 slot directly.
        let (_, picked_big) = page.allocate(size2(48, 48)).unwrap();
        assert_eq!(picked_big.origin, slot_big.origin);

        // ADR-0023 shrink-back on reset after an oversized free-slot burst.
        for i in 0..512_u16 {
            let v = make_variant(10 + i);
            let s = Slot {
                origin: [0, 0],
                capacity: [4, 4],
            };
            entries.insert(v, tile(0, s));
            page.glyphs.push(v);
        }
        assert_eq!(page.reclaim_tiles(0, &mut entries, &mut icons), 512);
        page.reset();
        assert!(page.speculatively_kept_serial == 0);
    }

    #[test]
    fn speculative_reclamation_recovers_prior_hot_tiles_on_same_frame() {
        let (adapter, device, _) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut atlas = renderer.empty_glyph_atlas();
        atlas.set_budget(GlyphAtlasBudget {
            max_pages: 1,
            max_bytes: 64 * 64,
        });

        let mut page = Page::new(64, PageKind::Coverage, 1);
        let (l_hot, s_hot) = page.allocate(size2(32, 64)).unwrap();
        let (l_cold, s_cold) = page.allocate(size2(32, 64)).unwrap();
        let make_variant = |glyph_id: u16| Variant {
            font_scope: FontScope::new(1, 0),
            raster: GlyphVariant {
                glyph: GlyphKey {
                    glyph_id,
                    size_px_q4: 32 * 16,
                    ..Default::default()
                },
                stroke_q4: 0,
                subpixel_x: 0,
                hint_mode: false,
            },
            distance: false,
            mtsdf: false,
        };
        let v_hot = make_variant(1);
        let v_cold = make_variant(2);
        atlas.entries.insert(
            v_hot,
            Tile {
                page: 0,
                array_layer: l_hot,
                mask: GlyphMaskMeta::new(GlyphMaskKind::MonochromeText, u16::MAX, false),
                texels: [0, 0],
                bounds: Rect::new(0.0, 0.0, 30.0, 62.0),
                hint_independent: true,
                slot: s_hot,
                used: 2,
                reused: true,
            },
        );
        atlas.entries.insert(
            v_cold,
            Tile {
                page: 0,
                array_layer: l_cold,
                mask: GlyphMaskMeta::new(GlyphMaskKind::MonochromeText, u16::MAX, false),
                texels: [0, 0],
                bounds: Rect::new(0.0, 0.0, 30.0, 62.0),
                hint_independent: true,
                slot: s_cold,
                used: 1,
                reused: false,
            },
        );
        page.glyphs.extend([v_hot, v_cold]);
        page.used = 2;
        page.last_collection = 2;
        atlas.serial = 2;
        atlas.pages.push(Some(page));

        // Frame 3: first glyph partially recycles v_cold and marks page used = serial 3.
        atlas.begin_frame();
        let (p_first, _, slot_first) = atlas
            .allocate(&device, 64, size2(32, 64), PageKind::Coverage)
            .unwrap()
            .unwrap();
        assert_eq!((p_first, slot_first.origin), (0, s_cold.origin));
        assert!(atlas.entries.contains_key(&v_hot));
        let _ = atlas.pages[0].as_mut().unwrap().touch(atlas.serial);

        // Second glyph in the SAME frame still fits by reclaiming the unused speculative v_hot.
        let (p_second, _, slot_second) = atlas
            .allocate(&device, 64, size2(32, 64), PageKind::Coverage)
            .unwrap()
            .unwrap();
        assert_eq!((p_second, slot_second.origin), (0, s_hot.origin));
        assert!(!atlas.entries.contains_key(&v_hot));
    }
}
