use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use etagere::{BucketedAtlasAllocator, Size, size2};
use fret_render::raster::RasterImage;

use super::{IconVariant, PADDING, Tile, Variant};

// etagere only frees a bucket once its last allocation dies. Keep the original
// padded footprint reserved and reuse it directly until the page is reset.
#[derive(Debug, Clone, Copy)]
pub(super) struct Slot {
    pub origin: [u16; 2],
    pub capacity: [u16; 2],
}

impl Slot {
    fn fits(self, size: Size) -> bool {
        i32::from(self.capacity[0]) >= size.width && i32::from(self.capacity[1]) >= size.height
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PageKind {
    Coverage,
    Color,
    Distance,
    DistanceMtsdf,
}

impl PageKind {
    pub(super) const COUNT: usize = 4;

    pub fn is_distance(self) -> bool {
        matches!(self, Self::Distance | Self::DistanceMtsdf)
    }

    pub fn view_dimension(self) -> wgpu::TextureViewDimension {
        if self.is_distance() {
            wgpu::TextureViewDimension::D2Array
        } else {
            wgpu::TextureViewDimension::D2
        }
    }

    pub(super) const FAMILIES: usize = Self::COUNT;

    pub fn append_index(self) -> usize {
        self as usize
    }

    pub fn format(self) -> wgpu::TextureFormat {
        match self {
            Self::Color => wgpu::TextureFormat::Rgba8UnormSrgb,
            Self::DistanceMtsdf => wgpu::TextureFormat::Rgba8Unorm,
            Self::Coverage | Self::Distance => wgpu::TextureFormat::R8Unorm,
        }
    }

    pub fn layers(self, device: &wgpu::Device) -> u32 {
        if self.is_distance() {
            4.min(device.limits().max_texture_array_layers)
        } else {
            1
        }
    }

    pub fn bytes_per_texel(self) -> u32 {
        match self {
            Self::Color | Self::DistanceMtsdf => 4,
            Self::Coverage | Self::Distance => 1,
        }
    }

    pub fn page_bytes(self, extent: u32, layers: u32) -> u64 {
        u64::from(extent).pow(2) * u64::from(self.bytes_per_texel() * layers)
    }
}

pub(super) struct Page {
    allocators: Vec<BucketedAtlasAllocator>,
    pub(super) glyphs: Vec<Variant>,
    pub(super) icons: Vec<IconVariant>,
    free: Vec<(u32, Slot)>,
    // Whole-prepare hits refresh page LRU without walking the tile table.
    pub last_collection: u64,
    // Set to the current frame serial when a cold, upload-free page was partially
    // recycled so remaining prior-frame tiles can be reclaimed later that frame.
    pub speculatively_kept_serial: u64,
    pub extent: u32,
    pub kind: PageKind,
    pub pin: Arc<PageLease>,
    // Separate from recorded bindings so an explicit clear can invalidate warmups.
    pub warmup: Weak<()>,
    pub used: u64,
    pub last_frame: u64,
    backing: Option<Backing>,
    uploads: Uploads,
}

struct Backing {
    texture: wgpu::Texture,
    binding: wgpu::BindGroup,
}

#[derive(Debug, Default)]
pub(super) struct PageLease {
    pub static_binding: Option<wgpu::BindGroup>,
    retired: AtomicBool,
    prepared: AtomicUsize,
}

impl PageLease {
    pub fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }

    pub fn reuse(&self) {
        self.retired.store(false, Ordering::Release);
    }

    pub fn is_retired(&self) -> bool {
        self.retired.load(Ordering::Acquire)
    }

    pub fn acquire_prepared(&self) {
        self.prepared.fetch_add(1, Ordering::AcqRel);
    }

    pub fn release_prepared(&self) {
        self.prepared.fetch_sub(1, Ordering::AcqRel);
    }

    pub fn prepared_count(&self) -> usize {
        self.prepared.load(Ordering::Acquire)
    }

    pub fn is_prepared(&self) -> bool {
        self.prepared_count() != 0
    }
}

#[derive(Default)]
struct Uploads {
    bytes: Vec<u8>,
    regions: Vec<Region>,
    merged: Vec<u8>,
}

struct Region {
    upload_serial: u64,
    origin: wgpu::Origin3d,
    size: wgpu::Extent3d,
    offset: usize,
}

pub(super) enum GrowOutcome {
    Allocated(u32, Slot),
    OverBudget(u64),
    Full,
}

impl Page {
    pub fn new(extent: u32, kind: PageKind, layers: u32) -> Self {
        Self {
            allocators: (0..layers)
                .map(|_| BucketedAtlasAllocator::new(size2(extent as i32, extent as i32)))
                .collect(),
            glyphs: Vec::new(),
            icons: Vec::new(),
            free: Vec::new(),
            last_collection: 0,
            speculatively_kept_serial: 0,
            backing: None,
            extent,
            kind,
            uploads: Uploads::default(),
            pin: Arc::default(),
            warmup: Weak::new(),
            used: 0,
            last_frame: 0,
        }
    }

    pub fn binding(&self) -> Option<&wgpu::BindGroup> {
        self.backing.as_ref().map(|backing| &backing.binding)
    }

    fn backing(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
    ) -> &Backing {
        self.backing.get_or_insert_with(|| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(crate::debug_labels::TEXTURE_ATLAS_PAGE),
                size: wgpu::Extent3d {
                    width: self.extent,
                    height: self.extent,
                    depth_or_array_layers: self.allocators.len() as u32,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.kind.format(),
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: Some(self.kind.view_dimension()),
            });
            let binding = crate::renderer::texture_binding(
                device,
                layout,
                sampler,
                &texture.create_view(&wgpu::TextureViewDescriptor {
                    label: Some(crate::debug_labels::VIEW_ATLAS_PAGE),
                    dimension: Some(self.kind.view_dimension()),
                    ..Default::default()
                }),
            );
            Backing { texture, binding }
        })
    }

    pub fn touch(&mut self, serial: u64) -> Option<Arc<PageLease>> {
        self.last_collection = serial;
        if std::mem::replace(&mut self.used, serial) == serial {
            return None;
        }
        self.pin.reuse();
        Some(Arc::clone(&self.pin))
    }

    pub fn is_pinned(&self) -> bool {
        Arc::strong_count(&self.pin) > 1 || self.is_prewarmed()
    }

    pub fn is_prewarmed(&self) -> bool {
        self.warmup.strong_count() != 0
    }

    pub fn is_cold(&self, serial: u64) -> bool {
        self.used != serial && !self.is_pinned()
    }

    pub fn layers(&self) -> u32 {
        self.allocators.len() as u32
    }

    pub fn byte_len(&self) -> u64 {
        self.kind
            .page_bytes(self.extent, self.allocators.len() as u32)
    }

    pub fn reclaim_tiles(
        &mut self,
        page_index: u32,
        entries: &mut rustc_hash::FxHashMap<Variant, Tile>,
        icons: &mut rustc_hash::FxHashMap<IconVariant, Tile>,
    ) -> usize {
        // Failed or abandoned staging can leave uploads waiting for the next
        // submit. Never enqueue overlapping regions in that upload stream.
        if !self.uploads.regions.is_empty() {
            return 0;
        }
        let last_collection = self.last_collection;
        self.reclaim_matching(page_index, entries, icons, |tile| tile.hot(last_collection))
    }

    /// Reclaims any remaining prior-frame tiles from a page that was partially recycled
    /// earlier in `serial` (so it held no external pin and had no pending uploads).
    pub fn reclaim_speculative_tiles(
        &mut self,
        page_index: u32,
        serial: u64,
        entries: &mut rustc_hash::FxHashMap<Variant, Tile>,
        icons: &mut rustc_hash::FxHashMap<IconVariant, Tile>,
    ) -> usize {
        if self.speculatively_kept_serial != serial {
            return 0;
        }
        self.speculatively_kept_serial = 0;
        self.reclaim_matching(page_index, entries, icons, |tile| tile.used == serial)
    }

    fn reclaim_matching(
        &mut self,
        page_index: u32,
        entries: &mut rustc_hash::FxHashMap<Variant, Tile>,
        icons: &mut rustc_hash::FxHashMap<IconVariant, Tile>,
        should_keep: impl Fn(Tile) -> bool,
    ) -> usize {
        let before = self.free.len();
        self.glyphs.retain(|key| {
            let Some(&tile) = entries.get(key) else {
                return false;
            };
            debug_assert_eq!(tile.page, page_index);
            if tile.page != page_index {
                return false;
            }
            if should_keep(tile) {
                return true;
            }
            self.free.push((tile.array_layer, tile.slot));
            entries.remove(key);
            false
        });
        self.icons.retain(|key| {
            let Some(&tile) = icons.get(key) else {
                return false;
            };
            debug_assert_eq!(tile.page, page_index);
            if tile.page != page_index {
                return false;
            }
            if should_keep(tile) {
                return true;
            }
            self.free.push((tile.array_layer, tile.slot));
            icons.remove(key);
            false
        });
        self.free.len() - before
    }

    pub fn allocate(&mut self, size: Size) -> Option<(u32, Slot)> {
        let req_area = u64::from(size.width.max(0) as u32) * u64::from(size.height.max(0) as u32);
        let best = self
            .free
            .iter()
            .enumerate()
            .filter(|(_, (_, slot))| slot.fits(size))
            .min_by_key(|(_, (_, slot))| {
                let cap_area = u64::from(slot.capacity[0]) * u64::from(slot.capacity[1]);
                cap_area.saturating_sub(req_area)
            })
            .map(|(index, (_, slot))| {
                let cap_area = u64::from(slot.capacity[0]) * u64::from(slot.capacity[1]);
                (index, cap_area)
            });
        // Reuse tightly matching reclaimed slots first; keep oversized slots intact
        // while fresh allocator space remains so tiny glyphs cannot starve large ones.
        if let Some((index, cap_area)) = best
            && cap_area <= req_area.saturating_mul(4).max(64)
        {
            return Some(self.free.swap_remove(index));
        }
        if let Some(fresh) = Self::allocate_in(&mut self.allocators, size) {
            return Some(fresh);
        }
        best.map(|(index, _)| self.free.swap_remove(index))
    }

    fn allocate_in(allocators: &mut [BucketedAtlasAllocator], size: Size) -> Option<(u32, Slot)> {
        allocators
            .iter_mut()
            .enumerate()
            .find_map(|(layer, allocator)| {
                let rect = allocator.allocate(size)?.rectangle;
                Some((
                    layer as u32,
                    Slot {
                        origin: [rect.min.x as u16, rect.min.y as u16],
                        capacity: [rect.width() as u16, rect.height() as u16],
                    },
                ))
            })
    }

    pub fn grow_for(&mut self, size: Size, max_extent: u32, max_delta_bytes: u64) -> GrowOutcome {
        if !self.can_grow_to(max_extent) {
            return GrowOutcome::Full;
        }
        // Grow the unpublished layout deterministically against the hardware/page cap,
        // independent of the byte budget so raising max_bytes never changes packing.
        let desired = self
            .extent
            .saturating_add(size.width.max(size.height) as u32)
            .min(max_extent);
        let mut allocators = self.allocators.clone();
        let mut extent = desired;
        loop {
            let grown = size2(extent as i32, extent as i32);
            allocators
                .iter_mut()
                .for_each(|allocator| allocator.grow(grown));
            if let Some((layer, allocation)) = Self::allocate_in(&mut allocators, size) {
                let new_bytes = self.kind.page_bytes(extent, self.allocators.len() as u32);
                let delta = new_bytes.saturating_sub(self.byte_len());
                if delta > max_delta_bytes {
                    return GrowOutcome::OverBudget(delta);
                }
                self.allocators = allocators;
                self.extent = extent;
                return GrowOutcome::Allocated(layer, allocation);
            }
            if extent == max_extent {
                return GrowOutcome::Full;
            }
            extent = max_extent;
        }
    }

    pub fn reserve(&mut self, extent: u32) {
        if self.can_grow_to(extent) {
            let size = size2(extent as i32, extent as i32);
            for allocator in &mut self.allocators {
                allocator.grow(size);
            }
            self.extent = extent;
        }
    }

    fn can_grow_to(&self, extent: u32) -> bool {
        self.backing.is_none() && self.extent < extent
    }

    pub fn reset(&mut self) {
        self.pin.reuse();
        self.free.clear();
        if self.free.capacity() > 256 {
            self.free.shrink_to(256);
        }
        self.speculatively_kept_serial = 0;
        self.allocators
            .iter_mut()
            .for_each(BucketedAtlasAllocator::clear);
        self.uploads_submitted(u64::MAX);
    }

    pub fn write(
        &mut self,
        [x, y, z]: [u32; 3],
        image: &RasterImage,
        upload_serial: &mut u64,
    ) -> [u32; 2] {
        let (width, height) = (image.placement().width, image.placement().height);
        let size = wgpu::Extent3d {
            width: width + 2 * PADDING,
            height: height + 2 * PADDING,
            depth_or_array_layers: 1,
        };
        let bpp = self.kind.bytes_per_texel() as usize;
        let stride = size.width as usize * bpp;
        let row_bytes = width as usize * bpp;
        debug_assert_eq!(image.data().len(), row_bytes * height as usize);
        let pad_bytes = PADDING as usize * bpp;
        let offset = self.uploads.bytes.len();
        // Include a transparent filter border when overwriting a recycled tile.
        self.uploads
            .bytes
            .resize(offset + stride * size.height as usize, 0);
        let top = offset + stride * PADDING as usize;
        let rows = &mut self.uploads.bytes[top..top + stride * height as usize];
        for (src, dst) in image
            .data()
            .chunks_exact(row_bytes)
            .zip(rows.chunks_exact_mut(stride))
        {
            dst[pad_bytes..pad_bytes + row_bytes].copy_from_slice(src);
        }
        *upload_serial += 1;
        self.uploads.regions.push(Region {
            upload_serial: *upload_serial,
            origin: wgpu::Origin3d { x, y, z },
            size,
            offset,
        });
        let (x, y) = (x + PADDING, y + PADDING);
        [x | (y << 16), (x + width) | ((y + height) << 16)]
    }

    pub fn stage(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        upload: &mut impl FnMut(
            wgpu::TexelCopyTextureInfo<'_>,
            wgpu::Extent3d,
            u32,
            &[u8],
        ) -> Result<(), crate::RenderError>,
    ) -> Result<u64, crate::RenderError> {
        if self.backing.is_none() {
            self.backing(device, layout, sampler);
        }
        let Some(Backing { texture, .. }) = &self.backing else {
            return Err(crate::RenderError::GlyphAtlasFull);
        };
        let Uploads {
            bytes,
            regions,
            merged,
        } = &mut self.uploads;
        let bpp = self.kind.bytes_per_texel();
        regions.sort_unstable_by_key(|region| {
            (
                region.origin.z,
                region.origin.y,
                region.size.height,
                region.origin.x,
            )
        });
        let mut remaining = &regions[..];
        while let Some((first, tail)) = remaining.split_first() {
            let mut size = first.size;
            let mut count = 1;
            for next in tail {
                if next.origin.z != first.origin.z
                    || next.origin.y != first.origin.y
                    || next.size.height != size.height
                    || next.origin.x != first.origin.x + size.width
                {
                    break;
                }
                size.width += next.size.width;
                count += 1;
            }
            let stride = size.width * bpp;
            let len = (stride * size.height) as usize;
            let payload = if count == 1 {
                &bytes[first.offset..first.offset + len]
            } else {
                merged.clear();
                merged.reserve(len);
                for row in 0..size.height as usize {
                    for tile in &remaining[..count] {
                        let tile_stride = (tile.size.width * bpp) as usize;
                        let src = tile.offset + row * tile_stride;
                        merged.extend_from_slice(&bytes[src..src + tile_stride]);
                    }
                }
                &merged[..]
            };
            upload(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: first.origin,
                    aspect: wgpu::TextureAspect::All,
                },
                size,
                stride,
                payload,
            )?;
            remaining = &remaining[count..];
        }
        Ok(bytes.len() as u64)
    }

    #[cfg(feature = "test-support")]
    pub(super) fn pending_uploads(&self) -> usize {
        self.uploads.regions.len()
    }

    pub fn uploads_submitted(&mut self, serial: u64) {
        let Uploads {
            bytes,
            regions,
            merged,
        } = &mut self.uploads;
        merged.clear();
        regions.retain(|region| region.upload_serial > serial);
        // Staging sorts regions spatially. Payloads stay in write order.
        if let Some(offset) = regions.iter().map(|region| region.offset).min() {
            if offset != 0 {
                bytes.drain(..offset);
                for region in regions {
                    region.offset -= offset;
                }
            }
        } else {
            bytes.clear();
        }
    }
}
