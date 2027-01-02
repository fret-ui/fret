//! Read-only cooked pages live outside dynamic admission and eviction.
use super::*;
use fret_render::raster::GLYPH_BAKE_RECIPE_VERSION;
use wgpu::TextureUsages as Usage;

type Key = (FontInstanceKey, u16, GlyphBakeRecipe);

fn static_recipe(recipe: GlyphBakeRecipe) -> GlyphBakeRecipe {
    recipe.with_max_extent(MAX_MASK_EXTENT as u16).canonical()
}

/// A baked tile with pen-relative bounds and a texel rectangle excluding its filter gutter.
#[derive(Clone, Copy, Debug)]
pub struct StaticGlyphEntry {
    /// Immutable font instance.
    font: FontInstanceKey,
    /// Face-local glyph index.
    pub glyph_id: u16,
    /// Inputs used by the offline baker.
    pub recipe: GlyphBakeRecipe,
    /// Top left texel, excluding padding.
    pub origin: [u32; 2],
    /// Stored width and height.
    pub size: [u32; 2],
    /// Pen-relative bounds from the baker.
    pub bounds: Rect,
}
impl StaticGlyphEntry {
    /// Creates a tile from the cook key, packed rectangle and pen-relative bounds.
    pub fn new(
        font: FontInstanceKey,
        glyph_id: u16,
        recipe: GlyphBakeRecipe,
        origin: [u32; 2],
        size: [u32; 2],
        bounds: Rect,
    ) -> Self {
        Self {
            font,
            glyph_id,
            recipe: recipe.canonical(),
            origin,
            size,
            bounds,
        }
    }
    /// Content identity used in the static lookup table.
    pub fn font(&self) -> FontInstanceKey {
        self.font
    }
}

/// Immutable single-layer page data. Resources must belong to the cache device.
#[derive(Debug)]
pub enum StaticPageSource<'a> {
    /// Upload tightly packed rows once on the supplied queue.
    Bytes(&'a wgpu::Queue, &'a [u8]),
    /// Retain a pre-uploaded sampled texture.
    Texture(&'a wgpu::Texture),
}
/// Description of one immutable atlas page.
#[derive(Debug)]
pub struct StaticGlyphPageDesc<'a> {
    /// Bake recipe ABI revision.
    pub algorithm_version: u16,
    /// Physical storage of every tile on this page.
    pub encoding: BakedPixelEncoding,
    /// Width and height in texels.
    pub size: [u32; 2],
    /// Initial pixels or a sampled texture.
    source: StaticPageSource<'a>,
    /// Index of cooked tiles.
    pub entries: &'a [StaticGlyphEntry],
}
impl<'a> StaticGlyphPageDesc<'a> {
    /// Describes the source, recipe version and index read from a cooked page.
    pub fn new(
        algorithm_version: u16,
        encoding: BakedPixelEncoding,
        size: [u32; 2],
        source: StaticPageSource<'a>,
        entries: &'a [StaticGlyphEntry],
    ) -> Self {
        Self {
            algorithm_version,
            encoding,
            size,
            source,
            entries,
        }
    }
}

/// A cache-local mount identity. Handles from other caches have no effect.
#[derive(Debug, Clone)]
pub struct StaticPageHandle {
    owner: Weak<SharedGlyphCacheInner>,
    id: u32,
}
struct PinnedStatic {
    lease: Arc<page::PageLease>,
    distance: bool,
    used: u64,
}
#[derive(Default)]
pub(super) struct StaticPool {
    static_pages: FxHashMap<u32, PinnedStatic>,
    static_entries: FxHashMap<Key, Tile>,
    next: u32,
}
impl StaticPool {
    pub(super) fn tile(&self, v: Variant) -> Option<Tile> {
        let GlyphFontKey::Content(key) = v.font else {
            return None;
        };
        self.static_entries
            .get(&(key, v.raster.glyph().glyph_id, static_recipe(v.recipe())))
            .copied()
    }
    pub(super) fn binding(&self, id: u32) -> Option<(&wgpu::BindGroup, bool)> {
        let p = self.static_pages.get(&id)?;
        Some((p.lease.static_binding.as_ref()?, p.distance))
    }
    pub(super) fn pin(&mut self, id: u32, serial: u64, pins: &mut Vec<GlyphPagePin>) -> bool {
        let Some(p) = self.static_pages.get_mut(&id) else {
            return false;
        };
        if p.used != serial {
            p.used = serial;
            pins.push(GlyphPagePin {
                index: id as usize,
                binding: None,
                page: p.lease.clone(),
                retire_pages: None,
                private: false,
            });
        }
        true
    }
}
impl PageKind {
    pub(super) fn from_encoding(encoding: BakedPixelEncoding) -> Self {
        use BakedPixelEncoding::*;
        match encoding {
            CoverageR8 => Self::Coverage,
            ColorRgba8 => Self::Color,
            SdfR8 => Self::Distance,
            MtsdfRgba8 => Self::DistanceMtsdf,
        }
    }
}
impl SharedGlyphCache {
    /// Mounts a validated cooked page. Duplicate canonical keys are rejected atomically.
    pub fn mount_static_page(
        &self,
        desc: StaticGlyphPageDesc<'_>,
    ) -> Result<StaticPageHandle, RenderError> {
        let StaticGlyphPageDesc {
            algorithm_version,
            encoding,
            size: [width, height],
            source,
            entries,
        } = desc;
        let invalid = RenderError::InvalidStaticGlyphPage;
        let device = &self.0.device;
        let limit = device
            .limits()
            .max_texture_dimension_2d
            .min(u16::MAX.into());
        if algorithm_version != GLYPH_BAKE_RECIPE_VERSION
            || entries.is_empty()
            || ![width, height].iter().all(|s| (1..=limit).contains(s))
        {
            return Err(invalid);
        }
        let kind = PageKind::from_encoding(encoding);
        let mut keys = FxHashSet::default();
        for entry in entries {
            let recipe = static_recipe(entry.recipe);
            let [x, y] = entry.origin;
            let [w, h] = entry.size;
            let b = entry.bounds;
            if !keys.insert((entry.font, entry.glyph_id, recipe))
                || recipe.algorithm_version() != algorithm_version
                || recipe.size_px_q4() == 0
                || w == 0
                || h == 0
                || w > width.saturating_sub(x)
                || h > height.saturating_sub(y)
                || ![b.x, b.y, b.width, b.height]
                    .into_iter()
                    .all(f32::is_finite)
                || b.width <= 0.0
                || b.height <= 0.0
                || recipe.representation()
                    != match kind {
                        PageKind::Coverage | PageKind::Color => Representation::Coverage,
                        PageKind::Distance => Representation::Sdf,
                        PageKind::DistanceMtsdf => Representation::Mtsdf,
                    }
            {
                return Err(invalid);
            }
        }
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let expected_dim = kind.view_dimension();
        let texture = match source {
            StaticPageSource::Bytes(queue, bytes) => {
                let stride = width * kind.bytes_per_texel();
                if bytes.len() as u64 != u64::from(stride) * u64::from(height) {
                    return Err(invalid);
                }
                let t = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(crate::debug_labels::TEXTURE_ATLAS_PAGE),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: kind.format(),
                    usage: Usage::TEXTURE_BINDING | Usage::COPY_DST,
                    view_formats: &[],
                    texture_binding_view_dimension: Some(expected_dim),
                });
                queue.write_texture(
                    t.as_image_copy(),
                    bytes,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(stride),
                        rows_per_image: None,
                    },
                    size,
                );
                t
            }
            StaticPageSource::Texture(t) => {
                if t.size() != size
                    || t.sample_count() != 1
                    || t.dimension() != wgpu::TextureDimension::D2
                    || t.format() != kind.format()
                    || !t.usage().contains(Usage::TEXTURE_BINDING)
                    || t.texture_binding_view_dimension()
                        .is_some_and(|dim| dim != expected_dim)
                {
                    return Err(invalid);
                }
                t.clone()
            }
        };
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some(crate::debug_labels::VIEW_ATLAS_PAGE),
            dimension: Some(expected_dim),
            mip_level_count: Some(1),
            ..Default::default()
        });
        let mut a = self.lock();
        if keys.iter().any(|k| a.cooked.static_entries.contains_key(k)) || a.cooked.next >= 1 << 31
        {
            return Err(invalid);
        }
        let layout = if kind.is_distance() {
            &a.sdf_layout
        } else {
            &a.layout
        };
        let binding = crate::renderer::texture_binding(device, layout, &a.sampler, &view);
        let mut lease = page::PageLease::default();
        lease.static_binding = Some(binding);
        let id = u32::MAX - a.cooked.next;
        a.cooked.next += 1;
        a.cooked.static_pages.insert(
            id,
            PinnedStatic {
                lease: Arc::new(lease),
                distance: kind.is_distance(),
                used: 0,
            },
        );
        for e in entries {
            let [x, y] = e.origin;
            let [w, h] = e.size;
            let mask = if kind == PageKind::Color {
                GlyphMaskKind::ColorBitmap
            } else {
                GlyphMaskKind::MonochromeText
            };
            a.cooked.static_entries.insert(
                (e.font, e.glyph_id, static_recipe(e.recipe)),
                Tile {
                    page: id,
                    array_layer: 0,
                    mask: GlyphMaskMeta::new(mask, u16::MAX, false)
                        .with_multi_channel_distance(kind == PageKind::DistanceMtsdf)
                        .with_distance_spread_texels(if kind.is_distance() {
                            e.recipe.spread_texels()
                        } else {
                            0
                        }),
                    texels: [x | (y << 16), (x + w) | ((y + h) << 16)],
                    bounds: e.bounds,
                    hint_independent: false,
                    slot: Slot {
                        origin: [x as u16, y as u16],
                        capacity: [w as u16, h as u16],
                    },
                    used: 0,
                    reused: false,
                },
            );
        }
        self.publish(&mut a);
        Ok(StaticPageHandle {
            owner: Arc::downgrade(&self.0),
            id,
        })
    }
    /// Removes lookup entries immediately. Recorded draws retain the binding through submission.
    pub fn unmount_static_page(&self, handle: StaticPageHandle) {
        if !handle.owner.ptr_eq(&Arc::downgrade(&self.0)) {
            return;
        }
        let mut a = self.lock();
        if a.cooked.static_pages.remove(&handle.id).is_some() {
            a.cooked.static_entries.retain(|_, v| v.page != handle.id);
            self.publish(&mut a);
        }
    }
}
