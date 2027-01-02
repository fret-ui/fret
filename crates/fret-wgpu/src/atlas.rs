//! Glyph rasterization and storage for monochrome masks, vector icons, and color glyphs.

mod cooked;
mod icon;
mod page;
mod shared;
use cooked::StaticPool;
pub use cooked::*;
use fret_render::{
    FontInstanceKey, TextRenderMode,
    raster::{
        BakedGlyphRepresentation as Representation, BakedPixelEncoding, GlyphBakeRecipe,
        MtsdfFallbackCounts,
    },
};
pub use shared::*;
use shared::{FrameUsage, Reclaim};

use std::{
    collections::VecDeque,
    fmt,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use etagere::{Size, size2};
pub(crate) use fret_render::raster::{GlyphDistance, GlyphRaster};
use fret_render::{
    FontScope, FontSource, IconId, PositionedGlyph, Rect,
    glyph::{GlyphMaskKind, GlyphMaskMeta},
    raster::{
        GlyphPlacement, GlyphRasterizer, GlyphVariant, IconRasterizer, MAX_MASK_EXTENT, RasterImage,
    },
};
pub(crate) use icon::{AtlasRasterSource, IconRasterCursor};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{DistanceFieldMode, renderer::RenderError};
use page::{GrowOutcome, Page, PageKind, Slot};

const PAGE_SIZE: u32 = MAX_MASK_EXTENT + 2 * PADDING;
const PADDING: u32 = 1;
// Do not shrink a mask to fit a budget smaller than a 16x16 page.
const MIN_PAGE_EXTENT: u32 = 16;
const MIN_PUBLIC_PAGE_EXTENT: u32 = 512;
const MAX_EMPTY_GLYPHS: usize = 1024;
const RETAINED_CLIPPED_INK: usize = 4096;
const DEFAULT_NEW_GLYPHS: u32 = 384;
const _: () = assert!(MAX_EMPTY_GLYPHS >= (DEFAULT_NEW_GLYPHS as usize) * 2);
pub(crate) const DEFAULT_MAX_EVICTIONS: u32 = 4;

/// Admission limits for persistent public glyph residency in a shared cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AdmissionLimits {
    /// Maximum distinct dynamic pages held by all live warmup handles. Zero disables pinning.
    pub max_pinned_glyph_pages: usize,
}

impl Default for AdmissionLimits {
    fn default() -> Self {
        Self {
            max_pinned_glyph_pages: 8,
        }
    }
}

impl AdmissionLimits {
    /// Sets the shared page ceiling, subject to the atlas capacity reserve.
    #[must_use]
    pub fn with_max_pinned_glyph_pages(mut self, pages: usize) -> Self {
        self.max_pinned_glyph_pages = pages;
        self
    }

    /// Intersects both allowances without relaxing either one.
    #[must_use]
    pub fn tighten(self, other: &Self) -> Self {
        let Self {
            max_pinned_glyph_pages,
        } = self;
        Self {
            max_pinned_glyph_pages: max_pinned_glyph_pages.min(other.max_pinned_glyph_pages),
        }
    }
}

/// Keeps dynamic glyph pages resident until dropped or the shared cache is cleared.
/// Overlapping handles share a lease. Static pages follow their mount lifetime.
#[derive(Debug, Default)]
#[must_use = "dropping the handle releases its glyph pages"]
pub struct GlyphPinHandle {
    leases: Vec<Arc<()>>,
    reclaim: Option<Arc<Reclaim>>,
}

impl Drop for GlyphPinHandle {
    fn drop(&mut self) {
        let Some(reclaim) = self.reclaim.take() else {
            return;
        };
        // Release every lease before signaling so a reentrant wake sees unpinned pages.
        let mut released_last = false;
        for lease in self.leases.drain(..) {
            if !released_last && Arc::weak_count(&lease) != 0 && Arc::into_inner(lease).is_some() {
                released_last = true;
            }
        }
        if released_last {
            reclaim.capacity_revision.fetch_add(1, Ordering::AcqRel);
            reclaim.signal();
        }
    }
}

/// Size selection for automatic text, in physical pixels per em after raster zoom.
/// Both thresholds are opt-in so the default preserves projection and DPR heuristics.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct TextRenderPolicy {
    /// Inclusive coverage threshold. Set to 16 for small CJK text, including at high DPR.
    /// Zero disables this override. Coverage wins if the thresholds overlap.
    pub small_coverage_max_px: f32,
    /// Promote larger automatic glyphs to the pass's distance format. Disabled by default.
    pub large_distance_min_px: Option<f32>,
    /// Request vertical hints for small pixel-snapped coverage outlines. Explicit
    /// coverage uses at least a 16 ppem threshold even when automatic overrides are off.
    pub prefer_small_hinting: bool,
}

impl Default for TextRenderPolicy {
    fn default() -> Self {
        Self {
            small_coverage_max_px: 0.0,
            large_distance_min_px: None,
            prefer_small_hinting: true,
        }
    }
}

impl TextRenderPolicy {
    /// Sets the inclusive small-text threshold.
    #[must_use]
    pub fn with_small_coverage_max_px(mut self, px: f32) -> Self {
        self.small_coverage_max_px = px;
        self
    }

    /// Sets the exclusive promotion threshold, or disables promotion with `None`.
    #[must_use]
    pub fn with_large_distance_min_px(mut self, px: Option<f32>) -> Self {
        self.large_distance_min_px = px;
        self
    }

    /// Selects vertical outline hinting for small coverage masks.
    #[must_use]
    pub fn with_prefer_small_hinting(mut self, prefer: bool) -> Self {
        self.prefer_small_hinting = prefer;
        self
    }

    pub(crate) fn normalized(self) -> Self {
        let Self {
            small_coverage_max_px,
            large_distance_min_px,
            prefer_small_hinting,
        } = self;
        Self {
            small_coverage_max_px: if small_coverage_max_px.is_finite() {
                small_coverage_max_px.max(0.)
            } else {
                0.
            },
            large_distance_min_px: large_distance_min_px.filter(|px| px.is_finite() && *px >= 0.),
            prefer_small_hinting,
        }
    }

    fn resolve(
        self,
        mode: TextRenderMode,
        distance: GlyphDistance,
        raster: GlyphRaster,
        size: u16,
    ) -> Option<GlyphRaster> {
        let force_distance = || {
            distance
                .raster(raster, size)
                .or_else(|| GlyphDistance::Transformed.raster(raster, size))
        };
        match mode {
            TextRenderMode::Coverage | TextRenderMode::PixelCrisp { .. } => None,
            TextRenderMode::Sdf | TextRenderMode::Mtsdf => force_distance(),
            TextRenderMode::Auto => {
                // The key already includes the surface scale.
                let px = f32::from(size) * raster.zoom() / 16.0;
                if px <= self.small_coverage_max_px {
                    None
                } else if self.large_distance_min_px.is_some_and(|min| px > min) {
                    force_distance()
                } else {
                    distance.raster(raster, size)
                }
            }
        }
    }

    fn coverage_variant(
        self,
        mode: TextRenderMode,
        raster: GlyphRaster,
        variant: GlyphVariant,
        snap: fret_render::SnapMode,
    ) -> GlyphVariant {
        // Small physical outlines still benefit from vertical hints at high DPR.
        // Keep subpixel phase and stroke in the cache identity.
        let max_px = if mode == TextRenderMode::Coverage {
            self.small_coverage_max_px.max(16.)
        } else {
            self.small_coverage_max_px
        };
        if raster.snap()
            && raster.zoom() == 1.0
            && snap == fret_render::SnapMode::Pixel
            && f32::from(variant.glyph().size_px_q4) <= max_px * 16.0
        {
            GlyphVariant::new(
                variant.glyph(),
                variant.stroke_q4(),
                variant.subpixel_x(),
                self.prefer_small_hinting,
            )
        } else {
            variant
        }
    }
}

/// Limits on resident glyph atlas textures, including pages leased by recorded passes.
/// Reducing the budget preserves leased pages until their passes release them.
/// The default allows 64 pages and 64 MiB of texels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct GlyphAtlasBudget {
    /// Largest dynamic page side, capped at 2048. Public atlases use a minimum of 512.
    pub max_page_extent: u32,
    /// Distance texture array depth, capped at 4 and device limits. Public atlases
    /// use a minimum of 1. Private atlases can disable distance pages with zero.
    pub distance_array_layers: u32,
    /// Maximum number of resident texture pages.
    pub max_pages: usize,
    /// One byte per coverage or SDF texel and four bytes per color or MTSDF texel.
    /// New tiles need a budget of at least 16 by 16 texels across all layers.
    pub max_bytes: u64,
}

/// Next action for incomplete glyph work. Retryable work takes priority over
/// budget drops, which are also reported independently by the prepared pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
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
    /// Even all permitted evictions cannot fit the request. Raise the budget,
    /// clear the atlas, or reduce demand before retrying.
    BudgetExhausted,
}

impl GlyphAtlasPressure {
    pub(crate) fn with_budget_status(self, exhausted: bool) -> Self {
        if self == Self::None && exhausted {
            Self::BudgetExhausted
        } else {
            self
        }
    }
}

impl GlyphAtlasBudget {
    /// Sets both residency ceilings, keeping the default texture geometry.
    pub fn new(max_pages: usize, max_bytes: u64) -> Self {
        Self {
            max_pages,
            max_bytes,
            ..Default::default()
        }
    }
}

impl Default for GlyphAtlasBudget {
    fn default() -> Self {
        Self {
            max_page_extent: PAGE_SIZE,
            distance_array_layers: 4,
            max_pages: 64,
            max_bytes: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum GlyphFontKey {
    Content(FontInstanceKey),
    Scoped(FontScope, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Variant {
    font: GlyphFontKey,
    raster: GlyphVariant,
    distance: bool,
    mtsdf: bool,
    nearest_bitmap: bool,
    spread: u8,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct GlyphTilePaint {
    pub stroke_width: f32,
    pub soft_radius: f32,
    pub spread: u8,
}

type IconVariant = (IconId, u32);

#[derive(Debug, Default)]
pub(crate) struct ClippedInk {
    pub(crate) policy: TextRenderPolicy,
    bounds: FxHashMap<Variant, Rect>,
    glyphs_in_draw: usize,
    empty_positions: Vec<u64>,
    pub(crate) clip: Option<Rect>,
    pub(crate) position: Option<usize>,
}

impl ClippedInk {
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
        let source = (draw.id(), draw.font_scope(), atlas_revision);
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
    fn recipe(self) -> GlyphBakeRecipe {
        let r = self.raster;
        GlyphBakeRecipe::new(
            if self.mtsdf {
                Representation::Mtsdf
            } else if self.distance {
                Representation::Sdf
            } else {
                Representation::Coverage
            },
            r.glyph().size_px_q4,
        )
        .with_spread_texels(self.spread)
        .with_stroke_q4(r.stroke_q4())
        .with_hint_mode(r.hint_mode())
        .with_nearest_bitmap(self.nearest_bitmap)
        .with_subpixel_x(r.subpixel_x())
        .canonical()
    }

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
                .with_multi_channel_distance(self.mask.is_multi_channel_distance())
                .with_distance_spread_texels(self.mask.distance_spread_texels()),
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
    pub(crate) index: usize,
    binding: Option<(wgpu::BindGroup, bool)>,
    page: Arc<page::PageLease>,
    retire_pages: Option<Arc<Reclaim>>,
    private: bool,
}

impl GlyphPagePin {
    fn belongs_to(&self, atlas: &GlyphAtlas) -> bool {
        self.retire_pages
            .as_ref()
            .is_some_and(|owner| Arc::ptr_eq(owner, &atlas.retire_pages))
    }

    pub(crate) fn public_binding(&self, page: u32) -> Option<(&wgpu::BindGroup, bool)> {
        if self.index != page as usize || self.private {
            return None;
        }
        self.binding
            .as_ref()
            .map(|(binding, distance)| (binding, *distance))
    }
}

impl GlyphPins {
    pub fn mark_prepared(&mut self) {
        for pin in &self.pages {
            pin.page.acquire_prepared();
        }
        *self.prepared.get_mut() = true;
    }

    pub fn release_prepared(&self) {
        self.suspend_prepared();
    }

    pub fn suspend_prepared(&self) -> bool {
        if self.prepared.swap(false, Ordering::AcqRel) {
            for pin in &self.pages {
                pin.page.release_prepared();
            }
            true
        } else {
            false
        }
    }

    pub fn restore_prepared(&self) {
        if !self.prepared.swap(true, Ordering::AcqRel) {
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
        self.retired.store(true, Ordering::Release);
    }

    /// Only the last owner may release pages and reuse the pin buffer.
    pub(crate) fn release_retired(&mut self) {
        if !std::mem::take(self.retired.get_mut()) {
            return;
        }
        // Release the entire pass before a reentrant wake can trim either atlas.
        let mut signals = [None, None];
        for pin in self.pages.drain(..) {
            if let Some(signal) = pin.retire_pages {
                signals[usize::from(pin.private)] = Some(signal);
            }
        }
        for signal in signals.into_iter().flatten() {
            signal.signal();
        }
    }
}

impl Drop for GlyphPins {
    fn drop(&mut self) {
        self.release_retired();
    }
}

/// Capacity changes only invalidate frames that omitted glyphs.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct AtlasRevisions {
    pub content: u64,
    pub capacity: u64,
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
    pub(crate) admission: AdmissionLimits,
    retire_pages: Arc<Reclaim>,
    budget_pending: bool,
    private: bool,
    upload_serial: u64,
    serial: u64,
    revision: u64,
    pub(crate) rasterizations: u32,
    pub(crate) deferred: u32,
    pub(crate) budget_dropped: u32,
    pub(crate) retry_pressure: GlyphAtlasPressure,
    pub(crate) budget_exhausted: bool,
    pub(crate) evictions: u32,
    pub(crate) reclaimed_tiles: u32,
    recent_pages: [Option<usize>; PageKind::COUNT],
    pub(crate) max_new_glyphs: u32,
    pub(crate) max_evictions: u32,
    pub(crate) max_page_extent: u32,
    pub(crate) append_pages: Option<[Option<usize>; PageKind::FAMILIES]>,
    rasterizer: GlyphRasterizer,
    font_keys: FxHashMap<(FontScope, u32), FontInstanceKey>,
    bitmap_strikes: FxHashMap<(GlyphFontKey, u16, u16), Option<u16>>,
    last_font: Option<(FontScope, u32, GlyphFontKey)>,
    font_order: VecDeque<(FontScope, u32)>,
    cooked: StaticPool,
    frame: Option<FrameUsage>,
    frame_id: u64,
    pub(crate) mode: DistanceFieldMode,
    pub(crate) text_mode: TextRenderMode,
    pub(crate) hits: GlyphCounters,
    pub(crate) max_mtsdf: u32,
    pub(crate) provisional: bool,
    mtsdf_attempts: u32,
    scratch: RasterImage,
    layout: wgpu::BindGroupLayout,
    sdf_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl fmt::Debug for GlyphAtlas {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("GlyphAtlas");
        if !self.private {
            debug.field("entries", &self.entries.len());
        }
        debug
            .field("pages", &self.page_count())
            .field("budget", &self.budget)
            .field("serial", &self.serial)
            .finish_non_exhaustive()
    }
}

pub(crate) struct TileMiss {
    variant: Variant,
    placement: GlyphPlacement,
    projected: Option<(GlyphPlacement, Variant)>,
    font_scope: FontScope,
    font_id: u32,
}

pub(crate) type GlyphMissHandler = for<'a> fn(
    &mut GlyphAtlas,
    &wgpu::Device,
    TileMiss,
    &dyn Fn(u32) -> Option<FontSource<'a>>,
    (&mut Vec<GlyphPagePin>, &mut ClippedInk),
    &mut dyn FnMut(Rect) -> bool,
) -> Result<Option<Tile>, RenderError>;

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
            admission: AdmissionLimits::default(),
            retire_pages: Arc::default(),
            budget_pending: false,
            private: false,
            upload_serial: 0,
            serial: 0,
            revision: 0,
            rasterizations: 0,
            deferred: 0,
            budget_dropped: 0,
            retry_pressure: GlyphAtlasPressure::None,
            budget_exhausted: false,
            evictions: 0,
            reclaimed_tiles: 0,
            recent_pages: [None; PageKind::COUNT],
            max_new_glyphs: DEFAULT_NEW_GLYPHS,
            max_evictions: DEFAULT_MAX_EVICTIONS,
            max_page_extent: PAGE_SIZE,
            append_pages: None,
            rasterizer: GlyphRasterizer::default(),
            font_keys: Default::default(),
            bitmap_strikes: Default::default(),
            last_font: None,
            font_order: Default::default(),
            cooked: Default::default(),
            frame: None,
            frame_id: 0,
            mode: Default::default(),
            text_mode: Default::default(),
            hits: Default::default(),
            max_mtsdf: DEFAULT_NEW_GLYPHS,
            provisional: false,
            mtsdf_attempts: 0,
            scratch: RasterImage::new(),
            layout: layout.clone(),
            sdf_layout: sdf_layout.clone(),
            sampler: sampler.clone(),
        }
    }

    pub(crate) fn into_private(mut self) -> Self {
        self.private = true;
        self
    }

    pub fn begin_frame(&mut self) {
        self.serial += 1;
        if self.frame.is_none() {
            self.frame_id += 1;
        }
        self.hits = GlyphCounters::default();
        self.mtsdf_attempts = 0;
        self.rasterizations = 0;
        self.deferred = 0;
        self.budget_dropped = 0;
        self.retry_pressure = GlyphAtlasPressure::None;
        self.budget_exhausted = false;
        self.evictions = 0;
        self.reclaimed_tiles = 0;
        self.recent_pages.fill(None);
        self.superseded_pins.clear();
    }

    pub fn touch_pinned_pages(&mut self, pins: &[GlyphPagePin]) {
        for pin in pins {
            if pin.belongs_to(self)
                && let Some(Some(page)) = self.pages.get_mut(pin.index)
                && Arc::ptr_eq(&page.pin, &pin.page)
            {
                page.used = self.serial;
                page.last_frame = self.frame_id;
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
        if pressure == GlyphAtlasPressure::BudgetExhausted {
            self.budget_exhausted = true;
            if !self.private {
                self.budget_dropped = self.budget_dropped.saturating_add(1);
            }
        } else {
            self.deferred = self.deferred.saturating_add(1);
            self.retry_pressure = self.retry_pressure.max(pressure);
        }
    }

    pub fn clear(&mut self) {
        self.revision += 1;
        self.entries.clear();
        self.font_keys.clear();
        self.bitmap_strikes.clear();
        self.last_font = None;
        self.font_order.clear();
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
                (Arc::strong_count(&page.pin) > 1)
                    .then(|| (Arc::downgrade(&page.pin), page.byte_len()))
            }));
    }

    pub(crate) fn update_budget(&mut self, budget: GlyphAtlasBudget) {
        if self.budget != budget {
            self.set_budget(budget);
        }
    }

    pub fn set_budget(&mut self, budget: GlyphAtlasBudget) {
        let previous = self.budget;
        self.budget = GlyphAtlasBudget {
            max_page_extent: budget.max_page_extent.clamp(
                if self.private {
                    0
                } else {
                    MIN_PUBLIC_PAGE_EXTENT
                },
                2048,
            ),
            distance_array_layers: budget
                .distance_array_layers
                .clamp(if self.private { 0 } else { 1 }, 4),
            ..budget
        };
        self.max_page_extent = self.budget.max_page_extent;
        if self.budget.max_pages > previous.max_pages
            || self.budget.max_bytes > previous.max_bytes
            || self.budget.max_page_extent != previous.max_page_extent
            || self.budget.distance_array_layers != previous.distance_array_layers
        {
            self.capacity_changed();
        }
        self.trim_to_budget();
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn revisions(&self) -> AtlasRevisions {
        AtlasRevisions {
            content: self.revision(),
            capacity: self.retire_pages.capacity_revision.load(Ordering::Acquire),
        }
    }

    fn capacity_changed(&mut self) {
        self.retire_pages
            .capacity_revision
            .fetch_add(1, Ordering::AcqRel);
    }

    pub fn page_count(&self) -> usize {
        self.pages.iter().flatten().count()
    }

    pub(crate) fn pinned_glyph_page_count(&self) -> usize {
        self.pages
            .iter()
            .flatten()
            .filter(|p| p.is_prewarmed())
            .count()
    }

    pub(crate) fn pin_prewarmed(
        &mut self,
        pins: &[GlyphPagePin],
    ) -> Result<GlyphPinHandle, RenderError> {
        // The atlas lock serializes admission. A concurrent handle drop can only
        // reduce usage. Local leases roll back together on any rejection without
        // arming `reclaim`, so rollback never fires a wake under the atlas lock.
        let mut handle = GlyphPinHandle {
            leases: Vec::new(),
            reclaim: None,
        };
        for pin in pins.iter().filter(|pin| pin.retire_pages.is_some()) {
            let page = self.pages[pin.index].as_mut().expect("live warmup page");
            debug_assert!(Arc::ptr_eq(&pin.page, &page.pin));
            let lease = page.warmup.upgrade().unwrap_or_else(|| {
                let lease = Arc::new(());
                page.warmup = Arc::downgrade(&lease);
                lease
            });
            handle.leases.push(lease);
        }
        // Leave room for at least one dynamic coverage page, even on small caches.
        let mut limit = self
            .admission
            .max_pinned_glyph_pages
            .min(self.budget.max_pages.saturating_sub(1));
        let (requested, bytes) = self
            .pages
            .iter()
            .flatten()
            .filter(|p| p.is_prewarmed())
            .fold((0usize, 0u64), |(count, bytes), page| {
                (count + 1, bytes + page.byte_len())
            });
        let min_spare_extent = if self.private {
            MIN_PAGE_EXTENT
        } else {
            MIN_PUBLIC_PAGE_EXTENT
        };
        let spare_bytes = PageKind::Coverage
            .page_bytes(min_spare_extent, 1)
            .min(self.page_byte_share())
            .max(PageKind::Coverage.page_bytes(MIN_PAGE_EXTENT, 1));
        if self.budget.max_bytes.saturating_sub(bytes) < spare_bytes {
            limit = limit.min(requested.saturating_sub(1));
        }
        if requested > limit {
            return Err(RenderError::GlyphPinLimitExceeded { requested, limit });
        }
        if !handle.leases.is_empty() {
            handle.reclaim = Some(Arc::clone(&self.retire_pages));
        }
        Ok(handle)
    }

    pub fn collect_retired_pages(&mut self) {
        self.release_retired_pages();
    }

    pub fn needs_trim(&self) -> bool {
        self.budget_pending || self.retire_pages.pending.load(Ordering::Acquire)
    }

    pub(crate) fn trim_idle_pages(&mut self, min_idle_frames: u64, target_bytes: u64) -> usize {
        self.trim_unpinned(min_idle_frames, usize::MAX, target_bytes)
    }

    fn trim_unpinned(
        &mut self,
        min_idle_frames: u64,
        target_pages: usize,
        target_bytes: u64,
    ) -> usize {
        let retire = self.retire_pages.pending.swap(false, Ordering::AcqRel);
        self.release_retired_pages();
        let (pages, mut bytes) = self.usage();
        let mut freed = 0;
        while pages - freed > target_pages || bytes > target_bytes {
            let Some((index, page)) = self.oldest_page(|page| {
                !page.is_pinned()
                    && self.frame_id.saturating_sub(page.last_frame) >= min_idle_frames
            }) else {
                break;
            };
            bytes -= page.byte_len();
            self.remove_page(index);
            freed += 1;
        }
        if freed != 0 {
            self.capacity_changed();
        }
        self.finish_trim((pages - freed, bytes), retire);
        freed
    }

    pub fn reclaim_unused_pages(&mut self) -> usize {
        let retire = self.retire_pages.pending.swap(false, Ordering::AcqRel);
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
        if reclaimed != 0 {
            self.capacity_changed();
        }
        self.finish_trim(self.usage(), retire);
        reclaimed
    }

    pub(crate) fn set_superseded_pins(&mut self, pins: &[GlyphPagePin]) {
        self.superseded_pins.clear();
        for pin in pins {
            if pin.belongs_to(self) {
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
        self.trim_unpinned(0, self.budget.max_pages, self.budget.max_bytes);
    }

    pub fn trim_after_prepare(&mut self) {
        self.release_retired_pages();
        let (mut pages, mut bytes) = self.usage();
        let retire = self.retire_pages.pending.swap(false, Ordering::AcqRel);
        let before = pages;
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
        if pages < before {
            self.capacity_changed();
        }
        self.finish_trim((pages, bytes), retire);
    }

    fn finish_trim(&mut self, (pages, bytes): (usize, u64), retire: bool) {
        self.budget_pending = self.exceeds_budget(pages, bytes);
        self.retire_pages
            .over_budget
            .store(self.budget_pending, Ordering::Release);
        if retire
            && self
                .pages
                .iter()
                .flatten()
                .any(|page| page.is_cold(self.serial) && page.pin.is_retired())
        {
            self.retire_pages.pending.store(true, Ordering::Release);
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

    pub(crate) fn snapshot_bindings(&self, pins: &mut [GlyphPagePin]) -> Result<(), RenderError> {
        for pin in pins
            .iter_mut()
            .filter(|pin| pin.retire_pages.is_none() || pin.belongs_to(self))
        {
            let (binding, distance) = self
                .binding(pin.index as u32)
                .ok_or(RenderError::GlyphAtlasFull)?;
            pin.binding = Some((binding.clone(), distance));
        }
        Ok(())
    }
    pub(crate) fn upload_serial(&self) -> u64 {
        self.upload_serial
    }

    pub fn binding(&self, page: u32) -> Option<(&wgpu::BindGroup, bool)> {
        if let Some(binding) = self.cooked.binding(page) {
            return Some(binding);
        }
        let page = self.pages.get(page as usize)?.as_ref()?;
        Some((page.binding()?, page.kind.is_distance()))
    }

    pub(crate) fn remember_font(&mut self, scope: FontScope, id: u32, key: FontInstanceKey) {
        const MAX_KEYS: usize = 4096;
        self.last_font = Some((scope, id, GlyphFontKey::Content(key)));
        if self.font_keys.insert((scope, id), key).is_none() {
            if self.font_order.len() == MAX_KEYS
                && let Some(old) = self.font_order.pop_front()
            {
                self.font_keys.remove(&old);
            }
            self.font_order.push_back((scope, id));
        }
    }

    pub fn tile<'a>(
        &mut self,
        device: &wgpu::Device,
        (font_scope, glyph, paint): (FontScope, PositionedGlyph, GlyphTilePaint),
        (raster, distance, snap): (GlyphRaster, GlyphDistance, fret_render::SnapMode),
        fonts: &impl Fn(u32) -> Option<FontSource<'a>>,
        (pins, ink): (&mut Vec<GlyphPagePin>, &mut ClippedInk),
        visible: impl FnMut(Rect) -> bool,
    ) -> Result<Option<Tile>, RenderError> {
        self.tile_with_miss(
            device,
            (font_scope, glyph, paint),
            (raster, distance, snap),
            (fonts, Self::rasterize_miss),
            (pins, ink),
            visible,
        )
    }

    pub(crate) fn tile_with_miss<'a>(
        &mut self,
        device: &wgpu::Device,
        (font_scope, glyph, paint): (FontScope, PositionedGlyph, GlyphTilePaint),
        (raster, distance, snap): (GlyphRaster, GlyphDistance, fret_render::SnapMode),
        (fonts, on_miss): (&dyn Fn(u32) -> Option<FontSource<'a>>, GlyphMissHandler),
        (pins, ink): (&mut Vec<GlyphPagePin>, &mut ClippedInk),
        mut visible: impl FnMut(Rect) -> bool,
    ) -> Result<Option<Tile>, RenderError> {
        let size_px_q4 = glyph.key.size_px_q4;
        if size_px_q4 == 0 || ink.is_empty_at_position() {
            return Ok(None);
        }
        let distance = ink
            .policy
            .resolve(self.text_mode, distance, raster, size_px_q4);
        let GlyphTilePaint {
            stroke_width,
            soft_radius,
            spread,
        } = paint;
        let font_id = glyph.key.font_id;
        // Keep this shortcut local to the atlas. A private run never consults the
        // public font map, even for identical numeric font and page IDs.
        let font = match self.last_font {
            Some((scope, id, key)) if id == font_id && scope == font_scope => key,
            _ => {
                let key = self.font_keys.get(&(font_scope, font_id)).copied().map_or(
                    GlyphFontKey::Scoped(font_scope, font_id),
                    GlyphFontKey::Content,
                );
                self.last_font = Some((font_scope, font_id, key));
                key
            }
        };
        let mut nominal = distance.unwrap_or(raster);
        let nearest_bitmap = matches!(self.text_mode, TextRenderMode::PixelCrisp { .. });
        if let TextRenderMode::PixelCrisp { base_ppem, .. } = self.text_mode {
            let zoom = if base_ppem != 0 {
                f32::from(base_ppem) * 16.0 / f32::from(size_px_q4)
            } else if stroke_width == 0.0 {
                let strike_key = (font, glyph.key.glyph_id, size_px_q4);
                let strike_q4 = if let Some(&cached) = self.bitmap_strikes.get(&strike_key) {
                    cached
                } else if let Some(source) = fonts(font_id) {
                    let resolved = GlyphRasterizer::nearest_bitmap_strike_ppem(
                        source,
                        glyph.key.glyph_id,
                        f32::from(size_px_q4) / 16.0,
                    )
                    .map(|ppem| (ppem * 16.0).round().clamp(1.0, f32::from(u16::MAX)) as u16);
                    if self.bitmap_strikes.len() >= 4096 {
                        self.bitmap_strikes.clear();
                    }
                    self.bitmap_strikes.insert(strike_key, resolved);
                    resolved
                } else {
                    None
                };
                strike_q4.map_or(1.0, |q4| f32::from(q4) / f32::from(size_px_q4))
            } else {
                1.0
            };
            nominal = nominal.with_snap(false).with_zoom(zoom);
        }
        let density = nominal.scale() * nominal.zoom();
        // Keep an extra texel for the edge filter. A stroke wider than the
        // available distance field needs its own rasterized outline and key.
        let half_stroke = stroke_width * 0.5 * density;
        let analytic = distance.is_some()
            && half_stroke + 1.0 <= 16.0
            && (self.text_mode == TextRenderMode::Mtsdf
                || (self.text_mode == TextRenderMode::Auto
                    && self.mode == DistanceFieldMode::Mtsdf));
        let Some(mut placement) =
            nominal.placement_with_snap(glyph, if analytic { 0.0 } else { stroke_width }, snap)
        else {
            return Ok(None);
        };
        if distance.is_none() {
            placement.variant =
                ink.policy
                    .coverage_variant(self.text_mode, nominal, placement.variant, snap);
        }
        let mut variant = Variant {
            font,
            raster: placement.variant.without_font_id(),
            distance: distance.is_some(),
            spread: if distance.is_some() {
                let radius = soft_radius * density + if analytic { half_stroke } else { 0.0 };
                spread.max((radius.ceil() + 1.0) as u8).clamp(6, 16)
            } else {
                0
            },
            mtsdf: analytic,
            nearest_bitmap,
        };
        if let Some(tile) = self.cached_tile(variant) {
            return Ok(self.visible_tile(tile, placement, pins, visible));
        }
        let projected = distance
            .and_then(|_| raster.placement_with_snap(glyph, stroke_width, snap))
            .map(|mut projected| {
                projected.variant =
                    ink.policy
                        .coverage_variant(self.text_mode, raster, projected.variant, snap);
                (
                    projected,
                    Variant {
                        raster: projected.variant.without_font_id(),
                        distance: false,
                        mtsdf: false,
                        spread: 0,
                        ..variant
                    },
                )
            });
        // Decide the actual recipe before looking up or publishing a fallback.
        // A tiny page cannot hold the distance border. Use the full projected
        // stroke here, never the un-stroked tile shared by analytic passes.
        if let Some((projected, coverage)) = projected
            && self.page_extent(
                device,
                if analytic {
                    PageKind::DistanceMtsdf
                } else {
                    PageKind::Distance
                },
            ) <= 2 * (PADDING + u32::from(variant.spread))
        {
            placement = projected;
            variant = coverage;
            if let Some(tile) = self.cached_tile(variant) {
                return Ok(self.visible_tile(tile, placement, pins, visible));
            }
        } else if let Some((projected, projected_variant)) = projected
            && let Some(tile) = self.cached_tile(projected_variant)
            && tile.mask.kind() == GlyphMaskKind::ColorBitmap
        {
            return Ok(self.visible_tile(tile, projected, pins, visible));
        }
        if self.skip_raster(variant, placement, ink, &mut visible) {
            return Ok(None);
        }
        on_miss(
            self,
            device,
            TileMiss {
                variant,
                placement,
                projected,
                font_scope,
                font_id,
            },
            fonts,
            (pins, ink),
            &mut visible,
        )
    }

    fn missing_font_bounds(
        miss: &TileMiss,
        visible: &mut dyn FnMut(Rect) -> bool,
    ) -> Result<Option<Tile>, RenderError> {
        // With no face to query, keep a generous margin around a potentially visible pen.
        let key = miss.variant.raster.glyph();
        let margin = f32::from(key.size_px_q4) / 4.0
            + f32::from(miss.variant.raster.stroke_q4()) / 32.0
            + 2.0;
        if visible(
            miss.placement
                .bounds(Rect::new(-margin, -margin, 2.0 * margin, 2.0 * margin)),
        ) {
            Err(RenderError::MissingFont(miss.font_id))
        } else {
            Ok(None)
        }
    }

    /// Cold-miss handler for passes without a font resolver; keeps font rasterization
    /// unreachable in font-free binaries while preserving missing-font culling and tracking.
    pub(crate) fn missing_font_only<'a>(
        &mut self,
        _device: &wgpu::Device,
        miss: TileMiss,
        fonts: &dyn Fn(u32) -> Option<FontSource<'a>>,
        (_pins, _ink): (&mut Vec<GlyphPagePin>, &mut ClippedInk),
        visible: &mut dyn FnMut(Rect) -> bool,
    ) -> Result<Option<Tile>, RenderError> {
        let _ = fonts(miss.font_id);
        Self::missing_font_bounds(&miss, visible)
    }

    pub(crate) fn rasterize_miss<'a>(
        &mut self,
        device: &wgpu::Device,
        miss: TileMiss,
        fonts: &dyn Fn(u32) -> Option<FontSource<'a>>,
        (pins, ink): (&mut Vec<GlyphPagePin>, &mut ClippedInk),
        visible: &mut dyn FnMut(Rect) -> bool,
    ) -> Result<Option<Tile>, RenderError> {
        let Some(source) = fonts(miss.font_id) else {
            return Self::missing_font_bounds(&miss, visible);
        };
        let TileMiss {
            mut variant,
            mut placement,
            projected,
            font_scope,
            font_id,
        } = miss;
        if let Some((projected, projected_variant)) = projected
            && projected.variant.stroke_q4() == 0
            && GlyphRasterizer::has_color_source(source, projected.variant.glyph())
        {
            variant = projected_variant;
            placement = projected;
            if self.skip_raster(variant, placement, ink, &mut *visible) {
                return Ok(None);
            }
        }
        let requested = variant;
        let provisional = variant.mtsdf && self.mtsdf_attempts >= self.max_mtsdf;
        if provisional {
            if !self.provisional
                || projected.is_none()
                || self.rasterizations >= self.max_new_glyphs
            {
                let mut scaled = self
                    .rasterizer
                    .scale(font_scope, source, placement.variant, MAX_MASK_EXTENT)
                    .ok_or(RenderError::InvalidFont(font_id))?;
                // Quota probes must keep the same outer ink as the cold bake.
                let pad = f32::from(variant.spread);
                if !scaled.ink_may_reach_clip(|bounds| {
                    visible(placement.bounds(bounds.outset(Default::default(), pad)))
                }) {
                    return Ok(None);
                }
            }
            let Some((projected, coverage)) = projected.filter(|_| self.provisional) else {
                self.defer(GlyphAtlasPressure::WorkQuota);
                return Ok(None);
            };
            placement = projected;
            variant = coverage;
            if let Some(tile) = self.cached_tile(variant) {
                let result = self.visible_tile(tile, placement, pins, visible);
                if result.is_some() {
                    self.defer(GlyphAtlasPressure::WorkQuota);
                    self.hits.provisional += 1;
                }
                return Ok(result);
            }
            if self.skip_raster(variant, placement, ink, &mut *visible) {
                if self.empty.contains(&variant) {
                    self.remember_empty(requested);
                }
                return Ok(None);
            }
        }
        let mut visible = |bounds| visible(placement.bounds(bounds));
        let pen_clipped = !visible(Rect::new(0.0, 0.0, 1.0, 1.0));
        let tile = self.rasterize(
            device,
            variant,
            (font_scope, source, font_id),
            (pen_clipped, placement, provisional),
            ink,
            visible,
        )?;
        let Some(tile) = tile else {
            if provisional && self.empty.contains(&variant) {
                self.remember_empty(requested);
            }
            return Ok(None);
        };
        if provisional {
            self.defer(GlyphAtlasPressure::WorkQuota);
            self.hits.provisional += 1;
        }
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
        if let Some(tile) = self.cooked.tile(variant) {
            return Some(tile);
        }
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
            if tile.page >= 1 << 31 {
                self.hits.cooked += 1;
            } else {
                self.hits.dynamic += 1;
            }
            self.pin(tile, pins);
            tile
        })
    }

    fn remember_empty(&mut self, variant: Variant) {
        if self.empty.insert(variant) {
            if self.empty_order.len() == MAX_EMPTY_GLYPHS
                && let Some(oldest) = self.empty_order.pop_front()
            {
                self.empty.remove(&oldest);
            }
            self.empty_order.push_back(variant);
        }
    }

    fn skip_raster(
        &self,
        variant: Variant,
        placement: GlyphPlacement,
        ink: &mut ClippedInk,
        visible: &mut (impl FnMut(Rect) -> bool + ?Sized),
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
        if tile.page >= 1 << 31 {
            self.cooked.pin(tile.page, self.serial, pins);
            return;
        }
        let index = tile.page as usize;
        if let Some(Some(page)) = self.pages.get_mut(index) {
            let recent = &mut self.recent_pages[page.kind as usize];
            if *recent == Some(index)
                && page.used == self.serial
                && page.last_collection == self.serial
            {
                return;
            }
            page.last_frame = self.frame_id;
            *recent = Some(index);
            let Some(page) = page.touch(self.serial) else {
                return;
            };
            pins.push(GlyphPagePin {
                index,
                binding: None,
                page,
                retire_pages: Some(Arc::clone(&self.retire_pages)),
                private: self.private,
            });
        }
    }

    fn rasterize(
        &mut self,
        device: &wgpu::Device,
        variant: Variant,
        (font_scope, source, font_id): (FontScope, FontSource<'_>, u32),
        (pen_clipped, placement, provisional): (bool, GlyphPlacement, bool),
        ink: &mut ClippedInk,
        mut visible: impl FnMut(Rect) -> bool,
    ) -> Result<Option<Tile>, RenderError> {
        let kind = if variant.mtsdf {
            PageKind::DistanceMtsdf
        } else if variant.distance {
            PageKind::Distance
        } else if variant.raster.stroke_q4() == 0
            && GlyphRasterizer::has_color_source(source, variant.raster.glyph())
        {
            PageKind::Color
        } else {
            PageKind::Coverage
        };
        // Optional coverage can fail even when the requested distance tile will fit
        // as soon as the next frame replenishes its bake quota.
        let on_exhaustion = if provisional {
            GlyphAtlasPressure::WorkQuota
        } else {
            GlyphAtlasPressure::BudgetExhausted
        };
        let mut recipe = variant.recipe();
        let extent = self.page_extent(device, kind).saturating_sub(2 * PADDING);
        if extent == 0 {
            let mut scaled = self
                .rasterizer
                .scale(font_scope, source, placement.variant, MAX_MASK_EXTENT)
                .ok_or(RenderError::InvalidFont(font_id))?;
            if scaled.ink_may_reach_clip(visible) {
                self.defer(on_exhaustion);
            }
            return Ok(None);
        }
        recipe = recipe.with_max_extent(extent.min(MAX_MASK_EXTENT) as u16);
        let id = variant.raster.glyph().glyph_id;
        let invalid = |_| RenderError::InvalidFont(font_id);
        if pen_clipped && let Some(clip) = ink.clip {
            let unit = placement.bounds(Rect::new(0., 0., 1., 1.));
            let pad = if kind.is_distance() {
                f32::from(recipe.spread_texels())
            } else {
                0.0
            };
            let relative = Rect::new(
                (clip.x - unit.x) / unit.width,
                (clip.y - unit.y) / unit.height,
                clip.width / unit.width,
                clip.height / unit.height,
            )
            .outset(Default::default(), pad);
            if !self
                .rasterizer
                .ink_may_reach_clip(&source, id, recipe, relative)
                .map_err(invalid)?
            {
                return Ok(None);
            }
        }
        if !self.request_raster() {
            return Ok(None);
        }
        if variant.mtsdf {
            self.mtsdf_attempts += 1;
        }
        let baked = match variant.font {
            GlyphFontKey::Content(key) => self
                .rasterizer
                .bake_glyph_with_key(&source, key, id, recipe),
            GlyphFontKey::Scoped(..) => self.rasterizer.bake_glyph(&source, id, recipe),
        }
        .map_err(invalid)?;
        let Some(bitmap) = baked else {
            // A clipped pen can reach rasterization to check for ink overhang.
            // Admit an empty cache entry only when the pen itself reaches the clip.
            ink.remember_empty_position();
            if !pen_clipped {
                self.remember_empty(variant);
            }
            return Ok(None);
        };
        if let Some(reason) = bitmap.fallback_reason {
            self.hits.fallbacks.record(reason);
        } else if bitmap.actual_representation == Representation::Mtsdf {
            self.hits.vector += 1;
        } else if variant.mtsdf {
            self.hits
                .fallbacks
                .record(fret_render::raster::MtsdfFallbackReason::ExtentLimit);
        }
        let bounds = bitmap.bounds;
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
        let kind = PageKind::from_encoding(bitmap.encoding);
        let mask_kind = if kind == PageKind::Color {
            GlyphMaskKind::ColorBitmap
        } else {
            GlyphMaskKind::MonochromeText
        };
        let hint_independent = bitmap.hint_independent;
        let spread = bitmap.distance_spread;
        self.scratch
            .copy_baked_pixels(&bitmap)
            .ok_or(RenderError::InvalidFont(font_id))?;
        let extent = self.page_extent(device, kind);
        self.store_image(device, extent, kind, mask_kind, bounds, on_exhaustion)
            .map(|tile| {
                tile.map(|tile| Tile {
                    hint_independent,
                    mask: tile.mask.with_distance_spread_texels(spread),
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
        on_exhaustion: GlyphAtlasPressure,
    ) -> Result<Option<Tile>, RenderError> {
        let placement = self.scratch.placement();
        let size = size2(
            (placement.width + 2 * PADDING) as i32,
            (placement.height + 2 * PADDING) as i32,
        );
        let Some((page, array_layer, allocation)) =
            self.allocate(device, extent, size, kind, on_exhaustion)
        else {
            return Ok(None);
        };
        let [x, y] = allocation.origin.map(u32::from);
        let texels = self
            .pages
            .get_mut(page)
            .and_then(Option::as_mut)
            .ok_or(RenderError::GlyphAtlasFull)?
            .write([x, y, array_layer], &self.scratch, &mut self.upload_serial);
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
            self.max_page_extent.min(512)
        } else {
            self.max_page_extent
        };
        device.limits().max_texture_dimension_2d.min(bound)
    }

    fn page_layers(&self, device: &wgpu::Device, kind: PageKind) -> u32 {
        if kind.is_distance() {
            kind.layers(device).min(self.budget.distance_array_layers)
        } else {
            1
        }
    }

    fn page_extent(&self, device: &wgpu::Device, kind: PageKind) -> u32 {
        let extent = self.max_page_extent_for(device, kind).min(extent_for_bytes(
            self.budget.max_bytes,
            kind,
            self.page_layers(device, kind),
        ));
        if self.budget.max_pages == 0 || extent < MIN_PAGE_EXTENT {
            0
        } else {
            extent
        }
    }

    fn allocate(
        &mut self,
        device: &wgpu::Device,
        extent: u32,
        size: Size,
        kind: PageKind,
        on_exhaustion: GlyphAtlasPressure,
    ) -> Option<(usize, u32, Slot)> {
        let min_extent = size.width.max(size.height) as u32;
        let layers = self.page_layers(device, kind);
        if self.budget.max_pages == 0
            || layers == 0
            || min_extent > extent
            || kind.page_bytes(min_extent.max(MIN_PAGE_EXTENT), layers) > self.budget.max_bytes
        {
            self.defer(on_exhaustion);
            return None;
        }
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
            return Some((index, layer, slot));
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
                return Some((index, layer, allocation));
            }
        }
        self.release_retired_pages();
        let (mut pages, mut bytes) = self.usage();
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
                            return Some((index, layer, allocation));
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
                return Some(reclaimed);
            }
            if self.evictions >= self.max_evictions {
                break (0, grow_needed_bytes);
            }
            // A sandbox preflight can replace its own previous page under pressure.
            // Keep the original binding alive for rollback without overwriting its texels.
            if let Some((index, page)) = self.oldest_page(|p| {
                p.used != self.serial
                    && p.kind.is_distance()
                    && kind.is_distance()
                    && p.kind != kind
                    && self
                        .superseded_pins
                        .iter()
                        .any(|pin| pin.ptr_eq(&Arc::downgrade(&p.pin)) && pin.strong_count() == 2)
            }) {
                let bytes_old = page.byte_len();
                let weak = Arc::downgrade(&page.pin);
                self.retired_pages.push((weak, bytes_old));
                self.remove_page(index);
                bytes -= bytes_old;
                pages -= 1;
                self.evictions += 1;
                continue;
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
                if allocation.is_none() {
                    self.defer(on_exhaustion);
                }
                return allocation.map(|(layer, allocation)| (index, layer, allocation));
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
            });
            self.defer(if pressure == GlyphAtlasPressure::BudgetExhausted {
                on_exhaustion
            } else {
                pressure
            });
            return None;
        }
        let mut page = Page::new(initial_extent, kind, layers);
        let Some((layer, allocation)) = page.allocate(size) else {
            self.defer(on_exhaustion);
            return None;
        };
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
        Some((index, layer, allocation))
    }

    fn allocation_pressure(&self, fits: impl Fn(usize, u64) -> bool) -> GlyphAtlasPressure {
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
            } else if page.pin.is_prepared() || page.is_prewarmed() {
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
                return pressure;
            }
        }
        GlyphAtlasPressure::BudgetExhausted
    }

    pub fn flush(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<u64, RenderError> {
        self.flush_with_stats(device, queue).map(|(bytes, _)| bytes)
    }

    pub fn flush_with_stats(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<(u64, u32), RenderError> {
        let stats = self.stage_uploads(device, |texture, extent, stride, bytes| {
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
        Ok(stats)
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
    ) -> Result<(u64, u32), RenderError> {
        let (_, mut bytes) = self.usage();
        let share = self.page_byte_share();
        let max_extent = self
            .max_page_extent
            .min(device.limits().max_texture_dimension_2d);
        let mut operations = 0_u32;
        let uploaded = self
            .pages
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
                    page.layers(),
                )));
                bytes += page.byte_len() - old_bytes;
                let layout = if page.kind.is_distance() {
                    &self.sdf_layout
                } else {
                    &self.layout
                };
                page.stage(
                    device,
                    layout,
                    &self.sampler,
                    &mut |texture, extent, stride, bytes| {
                        upload(texture, extent, stride, bytes)?;
                        operations = operations.saturating_add(1);
                        Ok(())
                    },
                )
            })
            .sum::<Result<u64, _>>()?;
        Ok((uploaded, operations))
    }

    pub fn uploads_submitted(&mut self) {
        self.confirm_uploads_through(self.upload_serial);
    }

    pub(crate) fn confirm_uploads_through(&mut self, serial: u64) {
        for page in self.pages.iter_mut().flatten() {
            page.uploads_submitted(serial);
        }
    }

    fn page_byte_share(&self) -> u64 {
        self.budget.max_bytes / self.budget.max_pages.clamp(1, PageKind::FAMILIES) as u64
    }
}

fn extent_for_bytes(bytes: u64, kind: PageKind, layers: u32) -> u32 {
    if layers == 0 {
        return 0;
    }
    let bound: u32 = if kind.is_distance() { 512 } else { 2048 };
    (bytes / u64::from(kind.bytes_per_texel() * layers))
        .isqrt()
        .min(u64::from(bound)) as u32
}

#[cfg(test)]
#[test]
fn warmup_limits_only_tighten() {
    let limits = AdmissionLimits::default();
    assert_eq!(limits.max_pinned_glyph_pages, 8);
    for a in [0, 1, 8, usize::MAX] {
        for b in [0, 2, 8, usize::MAX] {
            let left = limits.with_max_pinned_glyph_pages(a);
            let right = limits.with_max_pinned_glyph_pages(b);
            let tightened = left.tighten(&right);
            assert_eq!(tightened.max_pinned_glyph_pages, a.min(b));
            assert_eq!(tightened, right.tighten(&left));
            assert_eq!(tightened, tightened.tighten(&left));
        }
    }
}

#[cfg(test)]
#[test]
fn automatic_size_policy_preserves_projection_and_explicit_modes() {
    use TextRenderMode::*;
    let default = TextRenderPolicy::default();
    let raster = GlyphRaster::new(2., 1., [0.; 2], true);
    for projection in [
        GlyphDistance::Upright,
        GlyphDistance::Transformed,
        GlyphDistance::World,
    ] {
        for size in [12, 16, 24, 64, 1200] {
            for raster in [raster, raster.with_snap(false).with_zoom(2.)] {
                assert_eq!(
                    default
                        .resolve(Auto, projection, raster, size * 16)
                        .map(|r| r.zoom()),
                    projection.raster(raster, size * 16).map(|r| r.zoom())
                );
            }
        }
    }
    let policy = default
        .with_small_coverage_max_px(16.)
        .with_large_distance_min_px(Some(24.));
    assert!(
        policy
            .resolve(Auto, GlyphDistance::Transformed, raster, 16 * 16)
            .is_none()
    );
    let distance = |mode, size| {
        policy
            .resolve(mode, GlyphDistance::Upright, raster, size)
            .is_some()
    };
    assert!(!distance(Auto, 16 * 16));
    assert!(!distance(Auto, 24 * 16));
    assert!(distance(Auto, 24 * 16 + 1));
    assert!(distance(Sdf, 12 * 16));
    assert!(distance(Mtsdf, 12 * 16));
    assert!(!distance(Coverage, 36 * 16));
    assert!(!distance(
        PixelCrisp {
            base_ppem: 16,
            world_aa: false
        },
        36 * 16
    ));
    assert!(
        policy
            .with_small_coverage_max_px(32.)
            .resolve(Auto, GlyphDistance::Upright, raster, 32 * 16)
            .is_none()
    );
}

#[cfg(test)]
#[test]
fn small_snapped_coverage_carries_vertical_hinting_into_bake_recipe_at_high_dpr() {
    use fret_render::{GlyphKey, SnapMode};
    for scale in [1., 2., 3.] {
        let raster = GlyphRaster::new(scale, 1., [0.; 2], true);
        let glyph = PositionedGlyph {
            key: GlyphKey {
                size_px_q4: 16 * 16,
                ..Default::default()
            },
            x: 0.25,
            y: 15.5,
        };
        let original = raster.placement(glyph, 1.).unwrap().variant;
        for prefer in [true, false] {
            let policy = TextRenderPolicy::default().with_prefer_small_hinting(prefer);
            let hinted = policy.coverage_variant(
                TextRenderMode::Coverage,
                raster,
                original,
                SnapMode::Pixel,
            );
            assert_eq!(hinted.unhinted(), original.unhinted());
            let recipe = Variant {
                font: GlyphFontKey::Scoped(FontScope::new(1, 0), 0),
                raster: hinted,
                distance: false,
                spread: 0,
                mtsdf: false,
                nearest_bitmap: false,
            }
            .recipe();
            assert_eq!(recipe.hint_mode(), prefer);
            assert!(
                !policy
                    .coverage_variant(
                        TextRenderMode::Coverage,
                        raster.with_snap(false),
                        original.unhinted(),
                        SnapMode::Pixel
                    )
                    .hint_mode()
            );
        }
    }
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
        ..Default::default()
    });
    for serial in [1, 2, 3, 4] {
        atlas.begin_frame();
        let (index, _, _) = atlas
            .allocate(
                &device,
                32,
                size2(32, 32),
                PageKind::Coverage,
                GlyphAtlasPressure::BudgetExhausted,
            )
            .unwrap();
        atlas.pages[index].as_mut().unwrap().used = serial;
    }
    let pinned = atlas.pages[0].as_ref().unwrap().pin.clone();
    atlas.pages[1].as_mut().unwrap().used = atlas.serial;
    atlas.max_evictions = 1;
    let (index, _, _) = atlas
        .allocate(
            &device,
            32,
            size2(32, 32),
            PageKind::Coverage,
            GlyphAtlasPressure::BudgetExhausted,
        )
        .unwrap();
    assert_eq!(index, 2);
    atlas.pages[index].as_mut().unwrap().used = atlas.serial;
    assert!(
        atlas
            .allocate(
                &device,
                32,
                size2(32, 32),
                PageKind::Coverage,
                GlyphAtlasPressure::BudgetExhausted
            )
            .is_none()
    );
    assert_eq!(atlas.evictions, 1);
    atlas.max_evictions = DEFAULT_MAX_EVICTIONS;
    assert!(
        atlas
            .allocate(
                &device,
                32,
                size2(32, 32),
                PageKind::Coverage,
                GlyphAtlasPressure::BudgetExhausted
            )
            .is_none()
    );
    assert_eq!(atlas.evictions, 1);
    drop(pinned);
    let (index, _, _) = atlas
        .allocate(
            &device,
            32,
            size2(32, 32),
            PageKind::Coverage,
            GlyphAtlasPressure::BudgetExhausted,
        )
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
    fn clearing_an_unregistered_reclaim_wake_is_allocation_free() {
        let reclaim = Reclaim::default();
        let allocations = allocation_counter::measure(|| {
            reclaim.set_reclaim_wake(None);
            reclaim.signal();
        });
        assert!(reclaim.pending.load(Ordering::Acquire));
        assert_eq!(allocations.count_total, 0, "{allocations:?}");
    }

    #[test]
    fn reclaim_registration_replaces_and_clears_the_published_callback() {
        let reclaim = Reclaim::default();
        let calls = Arc::new(std::sync::atomic::AtomicU64::new(0));
        for amount in [1, 10] {
            let calls = Arc::clone(&calls);
            reclaim.set_reclaim_wake(Some(Arc::new(move || {
                calls.fetch_add(amount, Ordering::Relaxed);
            })));
            reclaim.signal();
            reclaim.pending.store(false, Ordering::Release);
        }
        reclaim.set_reclaim_wake(None);
        reclaim.signal();
        assert_eq!(calls.load(Ordering::Relaxed), 11);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn first_reclaim_signal_without_a_wake_is_allocation_free() {
        let reclaim = Reclaim::default();
        let allocations = allocation_counter::measure(|| reclaim.signal());
        assert!(reclaim.pending.load(Ordering::Acquire));
        assert_eq!(allocations.count_total, 0, "{allocations:?}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn private_page_geometry_never_rounds_host_ceilings_up() {
        let (adapter, device, _) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut atlas = renderer.empty_glyph_atlas().into_private();
        for max_page_extent in [256, 32, 0] {
            atlas.set_budget(GlyphAtlasBudget {
                max_page_extent,
                distance_array_layers: 1,
                ..Default::default()
            });
            for kind in [
                PageKind::Coverage,
                PageKind::Color,
                PageKind::Distance,
                PageKind::DistanceMtsdf,
            ] {
                assert_eq!(atlas.page_extent(&device, kind), max_page_extent);
            }
        }
        atlas.set_budget(GlyphAtlasBudget {
            distance_array_layers: 0,
            ..Default::default()
        });
        assert_eq!(atlas.page_extent(&device, PageKind::Distance), 0);
        assert!(atlas.page_extent(&device, PageKind::Coverage) > 0);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn public_binding_skips_a_private_pin_with_the_same_page_number() {
        let (adapter, device, queue) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut public = renderer.empty_glyph_atlas();
        let mut private = renderer.empty_glyph_atlas().into_private();
        let mut pins = Vec::new();
        for atlas in [&mut private, &mut public] {
            atlas.begin_frame();
            atlas.scratch = RasterImage::from_pixels(
                fret_render::raster::RasterContent::Mask,
                fret_render::raster::RasterPlacement {
                    width: 1,
                    height: 1,
                    ..Default::default()
                },
                vec![255],
            )
            .unwrap();
            let tile = atlas
                .store_image(
                    &device,
                    64,
                    PageKind::Coverage,
                    GlyphMaskKind::MonochromeText,
                    Rect::new(0., 0., 1., 1.),
                    GlyphAtlasPressure::BudgetExhausted,
                )
                .unwrap()
                .unwrap();
            atlas.pin(tile, &mut pins);
            atlas.flush(&device, &queue).unwrap();
            atlas.snapshot_bindings(&mut pins).unwrap();
        }
        assert_eq!((pins[0].index, pins[1].index), (0, 0));
        assert!(pins[0].binding.is_some());
        assert!(pins[0].public_binding(0).is_none());
        assert_eq!(
            pins.iter().find_map(|pin| pin.public_binding(0)),
            public.binding(0)
        );
    }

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
                ..Default::default()
            });
            atlas.begin_frame();
            for &(side, kind) in requests {
                let extent = atlas.page_extent(&device, kind);
                let allocated = atlas.allocate(
                    &device,
                    extent,
                    size2(side, side),
                    kind,
                    GlyphAtlasPressure::BudgetExhausted,
                );
                match allocated {
                    Some((index, _, _)) => {
                        atlas.pages[index].as_mut().unwrap().used = atlas.serial;
                    }
                    None => {
                        assert!(atlas.budget_exhausted);
                        assert_eq!(atlas.retry_pressure, GlyphAtlasPressure::None);
                        assert_eq!(atlas.budget_dropped, 1);
                        return None;
                    }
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
                        "{requests:?} regressed from success to budget exhaustion at {max_bytes} B"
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
                        ..Default::default()
                    });
                    atlas.begin_frame();
                    for (side, kind) in order {
                        let extent = atlas.page_extent(&device, kind);
                        let (index, _, _) = atlas
                            .allocate(
                                &device,
                                extent,
                                size2(side, side),
                                kind,
                                GlyphAtlasPressure::BudgetExhausted,
                            )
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
            ..Default::default()
        };
        let sources = [font_test_data::AHEM, font_test_data::CBDT]
            .map(|data| FontSource::new(data, 0, &[], false, None));
        let glyph = |font_id, ch| PositionedGlyph {
            key: GlyphKey {
                font_id,
                glyph_id: FontRef::from_index(sources[font_id as usize].data(), 0)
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
                        (FontScope::new(1, 0), glyph, GlyphTilePaint::default()),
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
                font: GlyphFontKey::Scoped(key.font_scope(), 0),
                raster: GlyphVariant::new(
                    GlyphKey {
                        glyph_id,
                        size_px_q4: 48 * 16,
                        ..Default::default()
                    },
                    0,
                    0,
                    false,
                ),
                distance: false,
                mtsdf: false,
                nearest_bitmap: false,
                spread: 0,
            };
            let bounds = Rect::new(0.0, 0.0, 9.0, 9.0);
            cache.public.bounds.insert(variant, bounds);
            cache.private.bounds.insert(variant, bounds);
        }

        list.clear();
        assert_ne!(key.revision(), list.cache_key().revision());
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
                ..Default::default()
            });
            atlas.append_pages = Some([None; PageKind::FAMILIES]);
            atlas.begin_frame();

            let (p0, _, _) = atlas
                .allocate(
                    &device,
                    64,
                    size2(32, 32),
                    kind,
                    GlyphAtlasPressure::BudgetExhausted,
                )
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
                .allocate(
                    &device,
                    64,
                    size2(16, 16),
                    kind,
                    GlyphAtlasPressure::BudgetExhausted,
                )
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
            font: GlyphFontKey::Scoped(FontScope::new(1, 0), 0),
            raster: GlyphVariant::new(
                GlyphKey {
                    glyph_id,
                    size_px_q4: 16 * 16,
                    ..Default::default()
                },
                0,
                0,
                false,
            ),
            distance: false,
            mtsdf: false,
            nearest_bitmap: false,
            spread: 0,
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
            ..Default::default()
        });

        let mut page = Page::new(64, PageKind::Coverage, 1);
        let (l_hot, s_hot) = page.allocate(size2(32, 64)).unwrap();
        let (l_cold, s_cold) = page.allocate(size2(32, 64)).unwrap();
        let make_variant = |glyph_id: u16| Variant {
            font: GlyphFontKey::Scoped(FontScope::new(1, 0), 0),
            raster: GlyphVariant::new(
                GlyphKey {
                    glyph_id,
                    size_px_q4: 32 * 16,
                    ..Default::default()
                },
                0,
                0,
                false,
            ),
            distance: false,
            mtsdf: false,
            nearest_bitmap: false,
            spread: 0,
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
            .allocate(
                &device,
                64,
                size2(32, 64),
                PageKind::Coverage,
                GlyphAtlasPressure::BudgetExhausted,
            )
            .unwrap();
        assert_eq!((p_first, slot_first.origin), (0, s_cold.origin));
        assert!(atlas.entries.contains_key(&v_hot));
        let _ = atlas.pages[0].as_mut().unwrap().touch(atlas.serial);

        // Second glyph in the SAME frame still fits by reclaiming the unused speculative v_hot.
        let (p_second, _, slot_second) = atlas
            .allocate(
                &device,
                64,
                size2(32, 64),
                PageKind::Coverage,
                GlyphAtlasPressure::BudgetExhausted,
            )
            .unwrap();
        assert_eq!((p_second, slot_second.origin), (0, s_hot.origin));
        assert!(!atlas.entries.contains_key(&v_hot));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn glyph_pin_handle_drop_signals_reclaim_and_capacity_only_on_last_live_release() {
        let (adapter, device, _) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut atlas = renderer.empty_glyph_atlas();
        atlas.set_budget(GlyphAtlasBudget::new(4, 4 * 32 * 32));
        atlas.admission = AdmissionLimits::default().with_max_pinned_glyph_pages(1);
        atlas.pages.push(Some(Page::new(32, PageKind::Coverage, 1)));
        atlas.pages.push(Some(Page::new(32, PageKind::Coverage, 1)));

        let wakes = Arc::new(std::sync::atomic::AtomicU64::new(0));
        atlas.retire_pages.set_reclaim_wake(Some(Arc::new({
            let wakes = Arc::clone(&wakes);
            move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            }
        })));

        let make_pin = |atlas: &GlyphAtlas, index: usize| GlyphPagePin {
            index,
            binding: None,
            page: Arc::clone(&atlas.pages[index].as_ref().unwrap().pin),
            retire_pages: Some(Arc::clone(&atlas.retire_pages)),
            private: false,
        };

        let rev0 = atlas.revisions().capacity;
        let first = atlas.pin_prewarmed(&[make_pin(&atlas, 0)]).unwrap();
        let second = atlas.pin_prewarmed(&[make_pin(&atlas, 0)]).unwrap();
        assert_eq!(atlas.pinned_glyph_page_count(), 1);

        // Over-budget rollback must not signal reclaim or bump capacity_revision.
        assert!(matches!(
            atlas.pin_prewarmed(&[make_pin(&atlas, 1)]),
            Err(RenderError::GlyphPinLimitExceeded {
                requested: 2,
                limit: 1
            })
        ));
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert_eq!(atlas.revisions().capacity, rev0);
        assert!(!atlas.retire_pages.pending.load(Ordering::Acquire));

        // Dropping an overlapping handle leaves the page pinned without signaling.
        drop(first);
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert_eq!(atlas.revisions().capacity, rev0);
        assert_eq!(atlas.pinned_glyph_page_count(), 1);

        // Dropping the last live handle bumps capacity_revision and signals reclaim.
        drop(second);
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert_eq!(atlas.revisions().capacity, rev0 + 1);
        assert!(atlas.retire_pages.pending.load(Ordering::Acquire));
        assert_eq!(atlas.pinned_glyph_page_count(), 0);

        // Subsequent atlas-side capacity changes continue monotonically on the shared atomic.
        atlas.capacity_changed();
        assert_eq!(atlas.revisions().capacity, rev0 + 2);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn clear_skips_warmup_only_pages_in_retired_list_and_stale_handle_drop_is_silent() {
        let (adapter, device, _) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut atlas = renderer.empty_glyph_atlas();
        atlas.set_budget(GlyphAtlasBudget::new(4, 4 * 32 * 32));
        atlas.pages.push(Some(Page::new(32, PageKind::Coverage, 1)));
        atlas.pages.push(Some(Page::new(32, PageKind::Coverage, 1)));

        let external_lease = Arc::clone(&atlas.pages[1].as_ref().unwrap().pin);
        let pin0 = GlyphPagePin {
            index: 0,
            binding: None,
            page: Arc::clone(&atlas.pages[0].as_ref().unwrap().pin),
            retire_pages: Some(Arc::clone(&atlas.retire_pages)),
            private: false,
        };
        let stale = atlas.pin_prewarmed(&[pin0]).unwrap();

        let wakes = Arc::new(std::sync::atomic::AtomicU64::new(0));
        atlas.retire_pages.set_reclaim_wake(Some(Arc::new({
            let wakes = Arc::clone(&wakes);
            move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            }
        })));

        atlas.clear();
        assert_eq!(atlas.retired_pages.len(), 1);
        assert_eq!(atlas.retired_pages[0].0.strong_count(), 1);

        let rev = atlas.revisions().capacity;
        drop(stale);
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert_eq!(atlas.revisions().capacity, rev);

        drop(external_lease);
        atlas.collect_retired_pages();
        assert!(atlas.retired_pages.is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pin_prewarmed_reserves_spare_coverage_page_for_privacy_mode() {
        let (adapter, device, _) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let make_pin = |atlas: &GlyphAtlas, index: usize, private: bool| GlyphPagePin {
            index,
            binding: None,
            page: Arc::clone(&atlas.pages[index].as_ref().unwrap().pin),
            retire_pages: Some(Arc::clone(&atlas.retire_pages)),
            private,
        };

        // Public atlas reserves one 512x512 coverage page (capped by page_byte_share).
        let mut public = renderer.empty_glyph_atlas();
        let page_bytes = PageKind::Coverage.page_bytes(MIN_PUBLIC_PAGE_EXTENT, 1);
        public.set_budget(GlyphAtlasBudget::new(4, 4 * page_bytes));
        for _ in 0..3 {
            public.pages.push(Some(Page::new(
                MIN_PUBLIC_PAGE_EXTENT,
                PageKind::Coverage,
                1,
            )));
        }
        let pins = [
            make_pin(&public, 0, false),
            make_pin(&public, 1, false),
            make_pin(&public, 2, false),
        ];
        let handle = public.pin_prewarmed(&pins).unwrap();
        drop(handle);

        // Leaving only 1024 B (< page_byte_share) must be rejected on a public atlas.
        public.set_budget(GlyphAtlasBudget::new(4, 3 * page_bytes + 1024));
        let pins = [
            make_pin(&public, 0, false),
            make_pin(&public, 1, false),
            make_pin(&public, 2, false),
        ];
        assert!(matches!(
            public.pin_prewarmed(&pins),
            Err(RenderError::GlyphPinLimitExceeded {
                requested: 3,
                limit: 2
            })
        ));

        // Private atlas only requires a MIN_PAGE_EXTENT x MIN_PAGE_EXTENT spare page.
        let mut private = renderer.empty_glyph_atlas().into_private();
        let min_private_bytes = PageKind::Coverage.page_bytes(MIN_PAGE_EXTENT, 1);
        private.set_budget(GlyphAtlasBudget::new(2, page_bytes + min_private_bytes));
        private.pages.push(Some(Page::new(
            MIN_PUBLIC_PAGE_EXTENT,
            PageKind::Coverage,
            1,
        )));
        let handle = private
            .pin_prewarmed(&[make_pin(&private, 0, true)])
            .unwrap();
        drop(handle);

        private.set_budget(GlyphAtlasBudget::new(2, page_bytes + min_private_bytes - 1));
        assert!(matches!(
            private.pin_prewarmed(&[make_pin(&private, 0, true)]),
            Err(RenderError::GlyphPinLimitExceeded {
                requested: 1,
                limit: 0
            })
        ));
    }
}
