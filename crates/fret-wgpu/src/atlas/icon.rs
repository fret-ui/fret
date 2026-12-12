use fret_render::{Icon, Rect, raster::IconRasterSize};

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
                if self.empty_icons.contains(&key) || !self.request_raster() {
                    return Ok(None);
                }
                if !self.icon_rasterizer.render(icon, size, &mut self.scratch) {
                    self.rasterizations -= 1;
                    if self.empty_icons.len() >= MAX_EMPTY_ICONS {
                        self.empty_icons.clear();
                    }
                    self.empty_icons.insert(key);
                    return Ok(None);
                }
                let Some(tile) =
                    self.store_image(device, extent, kind, mask_kind, Rect::default())?
                else {
                    return Ok(None);
                };
                self.icons.insert(key, tile);
                self.pages[tile.page as usize]
                    .as_mut()
                    .expect("resident icon page")
                    .icons
                    .push(key);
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
    use fret_render::{IconPath, IconStyle};

    fn empty_icon() -> Icon {
        Icon::new([IconPath::new("M0 0H24", IconStyle::Stroke { width: 0.0 })])
    }

    #[test]
    fn empty_icon_leaves_the_only_raster_slot_for_a_visible_icon() {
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

        assert!(tile(&mut atlas, &empty, 24.0).is_none());
        assert!(tile(&mut atlas, &filled, 24.0).is_some());
        assert!(tile(&mut atlas, &empty, 24.0).is_none());
        assert_eq!((atlas.rasterizations, atlas.deferred), (1, 0));

        assert!(tile(&mut atlas, &empty, 12.0).is_none());
        assert_eq!(atlas.deferred, 1);
        atlas.begin_frame();
        assert!(tile(&mut atlas, &empty, 12.0).is_none());
        assert_eq!((atlas.rasterizations, atlas.deferred), (0, 0));
        assert_eq!(atlas.empty_icons.len(), 2);
    }

    #[test]
    fn empty_icon_cache_stays_bounded_and_clears_with_the_atlas() {
        let (adapter, device, _) = crate::renderer::noop_device();
        let renderer = crate::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut atlas = renderer.empty_glyph_atlas();
        atlas.max_new_glyphs = 1;
        atlas.begin_frame();
        let bounds = Rect::new(0.0, 0.0, 1.0, 1.0);
        let mut pins = Vec::new();
        for _ in 0..=MAX_EMPTY_ICONS {
            let tile = atlas
                .icon_tile(
                    &device,
                    &empty_icon(),
                    (bounds, bounds, [1.0; 2]),
                    &mut pins,
                    |_| true,
                )
                .unwrap();
            assert!(tile.is_none());
            assert!(atlas.empty_icons.len() <= MAX_EMPTY_ICONS);
        }
        assert_eq!(
            (atlas.page_count(), atlas.rasterizations, atlas.deferred),
            (0, 0, 0)
        );
        assert!(!atlas.empty_icons.is_empty());
        atlas.clear();
        assert!(atlas.empty_icons.is_empty());
    }
}
