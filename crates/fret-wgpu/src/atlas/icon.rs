use fret_render::{DrawListCacheKey, Icon, IconStyle, Rect, raster::IconRasterSize};

use super::{
    GlyphAtlas, GlyphAtlasPressure, GlyphMaskKind, GlyphPagePin, PADDING, Tile, page::PageKind,
};
use crate::renderer::RenderError;

const MAX_EMPTY_ICONS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AtlasRasterSource {
    pub draw_list: DrawListCacheKey,
    pub logical_size: (f32, f32),
    pub scale: f32,
    pub world_space: bool,
    pub pixel_extent: [u32; 2],
}

#[derive(Debug, Default)]
pub(crate) struct IconRasterCursor {
    visited: usize,
    start: usize,
    next: Option<usize>,
    source: Option<(AtlasRasterSource, u32, u64)>,
    resolved_prefix: usize,
    first_unresolved: Option<usize>,
}

impl GlyphAtlas {
    pub(crate) fn begin_icon_frame(
        &self,
        device: &wgpu::Device,
        cursor: &mut IconRasterCursor,
        source: Option<AtlasRasterSource>,
    ) {
        let source = source.map(|source| {
            (
                source,
                self.page_extent(device, PageKind::Coverage),
                self.icon_tile_revision,
            )
        });
        // In an unchanged stream with no tile evictions, missing tiles in the
        // resolved prefix were empty. Keep that proof when their FIFO entries age out.
        cursor.resolved_prefix = if source.is_some() && cursor.source == source {
            cursor.first_unresolved.unwrap_or(cursor.visited)
        } else {
            0
        };
        cursor.source = source;
        cursor.visited = 0;
        cursor.start = cursor.next.take().unwrap_or_default();
        cursor.first_unresolved = None;
    }

    pub(crate) fn icon_tile(
        &mut self,
        device: &wgpu::Device,
        icon: &Icon,
        (raster_bounds, placement, density): (Rect, Rect, [f32; 2]),
        (pins, cursor): (&mut Vec<GlyphPagePin>, &mut IconRasterCursor),
        visible: impl FnOnce(Rect) -> bool,
    ) -> Result<Option<Tile>, RenderError> {
        let mask_kind = GlyphMaskKind::LinearIcon;
        let kind = PageKind::Coverage;
        let extent = self.page_extent(device, kind);
        // Keep looking up resident icons when new allocations are disabled.
        let raster_extent = if extent == 0 {
            self.max_page_extent_for(device, kind)
        } else {
            extent
        };
        let Some(size) = IconRasterSize::new(
            icon,
            raster_bounds,
            density,
            raster_extent.saturating_sub(2 * PADDING),
        ) else {
            return Ok(None);
        };
        let bounds = size.paint_bounds(placement);
        if !visible(bounds) {
            return Ok(None);
        }
        // Count all visible requests so cache hits and negative-cache evictions don't
        // shift the resume point in a repeated draw stream.
        let ordinal = cursor.visited;
        cursor.visited += 1;
        let [width, height] = size.pixels();
        // The page stores texel coordinates in 16 bits, and both extents fit the page.
        let key = (icon.id(), width | (height << 16));
        let tile = match self.icons.get_mut(&key) {
            Some(tile) => tile.touch(self.serial),
            None => {
                if (ordinal < cursor.resolved_prefix
                    && cursor.source.is_some_and(|(_, _, revision)| revision == self.icon_tile_revision))
                    || self.empty_icons.contains(&key)
                    || icon.paths().iter().all(|path| {
                        path.data().is_empty() || matches!(path.style(), IconStyle::Stroke { width } if !width.is_finite() || width <= 0.0)
                    })
                {
                    return Ok(None);
                }
                if extent == 0 {
                    cursor.first_unresolved.get_or_insert(ordinal);
                    self.defer(GlyphAtlasPressure::BudgetExhausted);
                    return Ok(None);
                }
                if ordinal < cursor.start {
                    cursor.first_unresolved.get_or_insert(ordinal);
                    self.defer(GlyphAtlasPressure::WorkQuota);
                    return Ok(None);
                }
                if !self.request_raster() {
                    cursor.first_unresolved.get_or_insert(ordinal);
                    // Once the negative cache fills, earlier empty icons may miss again
                    // on the next pass. Give the unvisited suffix first use of the quota.
                    if self.empty_icons.len() == MAX_EMPTY_ICONS {
                        cursor.next.get_or_insert(ordinal);
                    }
                    return Ok(None);
                }
                if !self.icon_rasterizer.render(icon, size, &mut self.scratch) {
                    if self.empty_icon_order.len() == MAX_EMPTY_ICONS
                        && let Some(oldest) = self.empty_icon_order.pop_front()
                    {
                        self.empty_icons.remove(&oldest);
                    }
                    self.empty_icons.insert(key);
                    self.empty_icon_order.push_back(key);
                    return Ok(None);
                }
                let Some(tile) = self
                    .store_image(
                        device,
                        extent,
                        kind,
                        mask_kind,
                        Rect::default(),
                        GlyphAtlasPressure::BudgetExhausted,
                    )
                    .inspect_err(|_| {
                        cursor.first_unresolved.get_or_insert(ordinal);
                    })?
                else {
                    cursor.first_unresolved.get_or_insert(ordinal);
                    return Ok(None);
                };
                self.icons.insert(key, tile);
                if let Some(Some(page)) = self.pages.get_mut(tile.page as usize) {
                    page.icons.push(key);
                }
                tile
            }
        };
        self.pin(tile, pins);
        Ok(Some(Tile { bounds, ..tile }))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use fret_render::IconPath;

    fn empty_icon() -> Icon {
        Icon::new([IconPath::new("M48 48H52V52H48Z", IconStyle::Fill)])
    }

    #[test]
    fn warmed_visible_hits_reuse_the_pin_buffer_and_protect_the_page() {
        let (adapter, device, queue) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut atlas = renderer.empty_glyph_atlas();
        atlas.set_budget(super::super::GlyphAtlasBudget {
            max_pages: 1,
            max_bytes: 32 * 32,
            ..Default::default()
        });
        let icon = Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]);
        let bounds = Rect::new(0.0, 0.0, 14.0, 14.0);
        let mut cursor = IconRasterCursor::default();
        let mut pins = Vec::new();
        let mut lookup = |atlas: &mut GlyphAtlas, pins: &mut Vec<GlyphPagePin>| {
            atlas
                .icon_tile(
                    &device,
                    &icon,
                    (bounds, bounds, [1.0; 2]),
                    (pins, &mut cursor),
                    |_| true,
                )
                .unwrap()
                .unwrap()
        };
        atlas.begin_frame();
        let first = lookup(&mut atlas, &mut pins);
        atlas.flush(&device, &queue).unwrap();
        let hit = allocation_counter::measure(|| {
            for _ in 0..32 {
                pins.clear();
                atlas.begin_frame();
                let tile = lookup(&mut atlas, &mut pins);
                assert_eq!((tile.page, tile.texels), (first.page, first.texels));
                assert_eq!(atlas.rasterizations, 0);
            }
        });
        assert_eq!((hit.count_total, hit.bytes_total), (0, 0));
        let full = etagere::size2(32, 32);
        atlas.begin_frame();
        assert!(
            atlas
                .allocate(
                    &device,
                    32,
                    full,
                    PageKind::Coverage,
                    GlyphAtlasPressure::BudgetExhausted
                )
                .is_none()
        );
        assert_eq!(atlas.retry_pressure, GlyphAtlasPressure::AwaitingSubmit);
        pins.clear();
        for limit in [0, 1] {
            atlas.begin_frame();
            atlas.max_evictions = limit;
            let allocation = atlas.allocate(
                &device,
                32,
                full,
                PageKind::Coverage,
                GlyphAtlasPressure::BudgetExhausted,
            );
            if limit == 0 {
                assert!(allocation.is_none());
                assert!(atlas.budget_exhausted);
                assert_eq!(atlas.retry_pressure, GlyphAtlasPressure::None);
                assert_eq!(atlas.budget_dropped, 1);
                assert_eq!(atlas.icons.len(), 1);
            } else {
                assert!(allocation.is_some());
                assert!(atlas.icons.is_empty());
            }
            assert_eq!(atlas.evictions, limit);
        }
    }

    #[test]
    fn distinct_empty_icons_charge_attempts_and_cached_or_prechecked_empties_are_free() {
        let (adapter, device, _) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut atlas = renderer.empty_glyph_atlas();
        atlas.max_new_glyphs = 1;
        atlas.begin_frame();

        let empty = empty_icon();
        let filled = Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]);
        let mut pins = Vec::new();
        let mut cursor = IconRasterCursor::default();
        let mut tile = |atlas: &mut GlyphAtlas, icon: &Icon, size| {
            let bounds = Rect::new(0.0, 0.0, size, size);
            atlas
                .icon_tile(
                    &device,
                    icon,
                    (bounds, bounds, [1.0; 2]),
                    (&mut pins, &mut cursor),
                    |_| true,
                )
                .unwrap()
        };

        let zero_stroke = Icon::new([IconPath::new("M0 0H24", IconStyle::Stroke { width: 0.0 })]);
        assert!(tile(&mut atlas, &zero_stroke, 24.0).is_none());
        assert_eq!(atlas.rasterizations, 0);
        assert!(tile(&mut atlas, &empty, 24.0).is_none());
        assert!(tile(&mut atlas, &empty, 24.0).is_none());
        assert_eq!((atlas.rasterizations, atlas.deferred), (1, 0));
        assert!(tile(&mut atlas, &empty_icon(), 24.0).is_none());
        assert!(tile(&mut atlas, &filled, 24.0).is_none());
        assert_eq!((atlas.rasterizations, atlas.deferred), (1, 2));
        atlas.begin_frame();
        assert!(tile(&mut atlas, &empty, 24.0).is_none());
        assert!(tile(&mut atlas, &filled, 24.0).is_some());
        assert_eq!((atlas.rasterizations, atlas.deferred), (1, 0));
        assert_eq!(atlas.empty_icons.len(), 1);
    }

    #[test]
    fn empty_icon_cache_stays_bounded_and_clears_with_the_atlas() {
        let (adapter, device, _) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut atlas = renderer.empty_glyph_atlas();
        atlas.max_new_glyphs = 1;
        let bounds = Rect::new(0.0, 0.0, 1.0, 1.0);
        let mut pins = Vec::new();
        let mut cursor = IconRasterCursor::default();
        let icons: Vec<_> = (0..=MAX_EMPTY_ICONS).map(|_| empty_icon()).collect();
        for icon in &icons {
            atlas.begin_frame();
            let tile = atlas
                .icon_tile(
                    &device,
                    icon,
                    (bounds, bounds, [1.0; 2]),
                    (&mut pins, &mut cursor),
                    |_| true,
                )
                .unwrap();
            assert!(tile.is_none());
            assert!(atlas.empty_icons.len() <= MAX_EMPTY_ICONS);
            assert_eq!(
                (atlas.page_count(), atlas.rasterizations, atlas.deferred),
                (0, 1, 0)
            );
        }
        assert_eq!(atlas.empty_icons.len(), MAX_EMPTY_ICONS);
        assert_eq!(atlas.empty_icon_order.front().unwrap().0, icons[1].id());
        atlas.clear();
        assert!(atlas.empty_icons.is_empty());
        assert!(atlas.empty_icon_order.is_empty());
    }
}
