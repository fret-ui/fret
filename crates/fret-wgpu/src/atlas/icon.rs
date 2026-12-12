use fret_render::{Icon, IconStyle, Rect, raster::IconRasterSize};

use super::{GlyphAtlas, GlyphMaskKind, GlyphPagePin, PADDING, Tile, page::PageKind};
use crate::renderer::RenderError;

const MAX_EMPTY_ICONS: usize = 256;

impl GlyphAtlas {
    pub(crate) fn icon_tile(
        &mut self,
        device: &wgpu::Device,
        icon: &Icon,
        (raster_bounds, placement, density): (Rect, Rect, [f32; 2]),
        pins: &mut Vec<GlyphPagePin>,
        visible: impl FnOnce(Rect) -> bool,
    ) -> Result<Option<Tile>, RenderError> {
        let mask_kind = GlyphMaskKind::LinearIcon;
        let kind = PageKind::Coverage;
        let extent = self.page_extent(device, kind);
        let Some(size) = IconRasterSize::new(
            icon,
            raster_bounds,
            density,
            extent.saturating_sub(2 * PADDING),
        ) else {
            return Ok(None);
        };
        let bounds = size.paint_bounds(placement);
        if !visible(bounds) {
            return Ok(None);
        }
        let [width, height] = size.pixels();
        // The page stores texel coordinates in 16 bits, and both extents fit the page.
        let key = (icon.id(), width | (height << 16));
        let tile = match self.icons.get(&key).copied() {
            Some(tile) => tile,
            None => {
                if self.empty_icons.contains(&key)
                    || icon.paths().iter().all(|path| {
                        path.data.is_empty() || matches!(path.style, IconStyle::Stroke { width } if !width.is_finite() || width <= 0.0)
                    })
                    || !self.request_raster()
                {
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
                let Some(tile) =
                    self.store_image(device, extent, kind, mask_kind, Rect::default())?
                else {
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
    fn distinct_empty_icons_charge_attempts_and_cached_or_prechecked_empties_are_free() {
        let (adapter, device, _) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut atlas = renderer.empty_glyph_atlas();
        atlas.max_new_glyphs = 1;
        atlas.begin_frame();

        let empty = empty_icon();
        let filled = Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]);
        let mut pins = Vec::new();
        let mut tile = |atlas: &mut GlyphAtlas, icon: &Icon, size| {
            let bounds = Rect::new(0.0, 0.0, size, size);
            atlas
                .icon_tile(&device, icon, (bounds, bounds, [1.0; 2]), &mut pins, |_| {
                    true
                })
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
        let icons: Vec<_> = (0..=MAX_EMPTY_ICONS).map(|_| empty_icon()).collect();
        for icon in &icons {
            atlas.begin_frame();
            let tile = atlas
                .icon_tile(&device, icon, (bounds, bounds, [1.0; 2]), &mut pins, |_| {
                    true
                })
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
