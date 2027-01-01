//! A hostless software rasterizer for [`fret_render::DrawList`].
//!
//! Repaint logical damage into caller-owned straight-alpha sRGB pixels. The
//! renderer replays each damaged area from its clear color in linear light.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod blur;
mod clip;
mod geometry;
mod glyph;
mod pixel;
mod quad;
mod raster;
mod scene;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support;
mod texture;

use std::fmt;

use fret_render::{
    Affine2d, Color, ColorTransfer, DamageRegion, DrawCmd, DrawList, FontResolver, GlyphRunSource,
    MaterialId, Rect, SnapMode, TextureId, UiSurface,
    glyph::{DEFAULT_GLYPH_DISPLAY_TRANSFER, GammaParams},
};
use rustc_hash::{FxHashMap, FxHashSet};

pub use glyph::CpuGlyphCache;
pub use texture::{CpuSampler, CpuTexture, CpuTextureAddress, CpuTextureFilter};

use geometry::PixelRect;
use raster::{Band, Frame, Scratch};
use scene::{Scene, Setup};

const MAX_WORLD_RASTER_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_WORLD_INTERMEDIATE_BYTES: u64 = 256 * 1024 * 1024;

/// Channel order of a straight-alpha, sRGB software target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CpuPixelFormat {
    /// Red, green, blue, and alpha bytes in that order.
    #[default]
    Rgba8Srgb,
    /// Blue, green, red, and alpha bytes in that order.
    Bgra8Srgb,
}

/// The writable image, with straight alpha and any row padding owned by the caller.
#[derive(Debug)]
pub struct CpuTarget<'a> {
    pixels: &'a mut [u8],
    width: u32,
    height: u32,
    stride: usize,
    format: CpuPixelFormat,
    scale_factor: f32,
}

impl<'a> CpuTarget<'a> {
    /// Describes caller-owned pixels. The renderer validates the buffer, stride and scale before drawing.
    pub const fn new(
        pixels: &'a mut [u8],
        width: u32,
        height: u32,
        stride: usize,
        format: CpuPixelFormat,
        scale_factor: f32,
    ) -> Self {
        Self {
            pixels,
            width,
            height,
            stride,
            format,
            scale_factor,
        }
    }

    /// Pixel bytes in top-to-bottom row order.
    pub const fn pixels(&self) -> &[u8] {
        &*self.pixels
    }

    /// Mutable pixel bytes in top-to-bottom row order.
    pub const fn pixels_mut(&mut self) -> &mut [u8] {
        self.pixels
    }

    /// Width in physical pixels.
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in physical pixels.
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Distance in bytes between the starts of consecutive rows.
    pub const fn stride(&self) -> usize {
        self.stride
    }

    /// Channel order of each four-byte pixel.
    pub const fn format(&self) -> CpuPixelFormat {
        self.format
    }

    /// Physical pixels per draw-list coordinate unit. Must be finite and positive.
    pub const fn scale_factor(&self) -> f32 {
        self.scale_factor
    }
}

/// How the software renderer handles backdrop blur commands.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub enum BackdropPolicy {
    /// Filters earlier draws in paint order with a separable box kernel in linear light.
    #[default]
    Blur,
    /// Composites a tint over the blur's clipped footprint and honors its opacity.
    TintedFallback {
        /// Straight linear tint color.
        tint: Color,
    },
}

/// CPU implementation of a material's per-pixel color. Samples may run on native worker
/// threads and can be repeated for the same pixel when reconstructing a backdrop.
pub trait CpuMaterialHook: Send + Sync {
    /// Reports whether the hook can shade draws for this material ID.
    fn supports(&self, material: MaterialId) -> bool;

    /// Returns a straight linear RGBA color for a covered pixel.
    fn sample(&self, sample: CpuMaterialSample<'_>) -> Color;
}

/// Per-pixel context passed to [`CpuMaterialHook::sample`].
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct CpuMaterialSample<'a> {
    /// Material selected by the draw command.
    pub material: MaterialId,
    /// Draw bounds in the command's local logical coordinate space.
    pub bounds: Rect,
    /// Sample center in the command's local logical coordinate space.
    pub point: [f32; 2],
    /// Material bytes borrowed from the draw list.
    pub payload: &'a [u8],
    /// Vertex count carried by the original draw command.
    pub vertex_count: u32,
}

/// Counts for one render call. An empty region produces zero counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CpuFrameStats {
    /// Unique destination pixels written. Backdrop reads and scratch writes are excluded.
    pub pixels_touched: usize,
    /// Draws intersecting the replay region, counted once even with multiple damage tiles.
    pub commands_drawn: usize,
    /// Render slots skipped during software replay.
    pub unsupported_slots: usize,
    /// Material draws skipped because the software backend could not shade them.
    pub unsupported_materials: usize,
    /// Transform scopes skipped because they could not be replayed as 2D affine transforms.
    pub unsupported_transforms: usize,
    /// Commands skipped because the software backend could not replay them.
    pub unsupported_commands: usize,
    /// Texture draws skipped because their IDs had no registered pixels.
    pub missing_textures: usize,
    /// Glyphs skipped because their masks could not be resolved.
    pub missing_glyphs: usize,
}

/// Failures validating a software target, texture, or draw list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CpuRenderError {
    /// The surface or target dimensions, scale, stride, or pixel buffer are invalid.
    InvalidTarget,
    /// The texture dimensions or byte length are invalid.
    InvalidTexture,
    /// Draw scopes are unbalanced or frame-local references are invalid.
    InvalidDrawList,
    /// Intermediate canvas or scratch memory exceeded the budget or could not be allocated.
    AllocationLimit,
}

impl fmt::Display for CpuRenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidTarget => "invalid CPU target dimensions, scale, stride, or buffer length",
            Self::InvalidTexture => "invalid CPU texture dimensions or byte length",
            Self::InvalidDrawList => "unbalanced draw scopes or invalid draw-list references",
            Self::AllocationLimit => {
                "CPU renderer intermediate memory budget or allocation limit exceeded"
            }
        })
    }
}

impl std::error::Error for CpuRenderError {}

/// CPU textures and glyphs can be shared across targets by reusing one renderer.
/// Scratch capacity grows on demand and is reused on subsequent frames.
pub struct CpuUiRenderer {
    glyphs: CpuGlyphCache,
    private_glyphs: Option<Box<CpuGlyphCache>>,
    textures: FxHashMap<TextureId, CpuTexture>,
    retained_texture_ids: FxHashSet<TextureId>,
    scene: Scene,
    scratch: Scratch,
    #[cfg(not(target_arch = "wasm32"))]
    band_scratch: Vec<Scratch>,
    threads: usize,
    backdrop: BackdropPolicy,
    clear: Color,
    glyph_presentation: (GammaParams, ColorTransfer),
    material: Option<Box<dyn CpuMaterialHook>>,
    world: Option<Box<WorldRaster>>,
}

impl fmt::Debug for CpuUiRenderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CpuUiRenderer")
            .field("textures", &self.textures.len())
            .field("glyph_bytes", &self.glyphs.resident_bytes())
            .field("threads", &self.threads)
            .field("backdrop", &self.backdrop)
            .field("clear", &self.clear)
            .finish_non_exhaustive()
    }
}

impl Default for CpuUiRenderer {
    fn default() -> Self {
        Self {
            glyphs: CpuGlyphCache::default(),
            private_glyphs: None,
            textures: FxHashMap::default(),
            retained_texture_ids: FxHashSet::default(),
            scene: Scene::default(),
            scratch: Scratch::default(),
            #[cfg(not(target_arch = "wasm32"))]
            band_scratch: Vec::new(),
            threads: 1,
            backdrop: BackdropPolicy::Blur,
            clear: Color::TRANSPARENT,
            glyph_presentation: (
                GammaParams::platform_default(),
                DEFAULT_GLYPH_DISPLAY_TRANSFER,
            ),
            material: None,
            world: None,
        }
    }
}

impl CpuUiRenderer {
    /// Creates a renderer with a transparent clear color and the default glyph cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Caps native worker threads for large redraws. Small redraws, and all WebAssembly
    /// redraws, use the calling thread. The default is one thread.
    pub fn set_threads(&mut self, threads: usize) {
        self.threads = threads.max(1);
    }

    /// Selects a backdrop policy for future renders. Invalidate affected buffers after a change.
    pub fn set_backdrop_policy(&mut self, policy: BackdropPolicy) {
        self.backdrop = policy;
    }

    /// Changes the starting color for damaged pixels. Invalidate buffers after a change.
    pub fn set_clear_color(&mut self, color: Color) {
        self.clear = color;
    }

    /// Tunes grayscale text presentation. Invalidate affected buffers after a change.
    pub fn set_glyph_presentation(&mut self, gamma: GammaParams, transfer: ColorTransfer) {
        if gamma.is_valid() {
            self.glyph_presentation = (gamma, transfer);
        }
    }

    /// Installs a software material hook, or clears it with `None`.
    pub fn set_material_hook(&mut self, hook: Option<Box<dyn CpuMaterialHook>>) {
        self.material = hook;
    }

    /// Configures the shared public cache. Secret text uses a separate 256 KiB cache.
    pub fn glyph_cache_mut(&mut self) -> &mut CpuGlyphCache {
        &mut self.glyphs
    }

    /// Registers pixels for an ID and returns the previous texture, if any.
    pub fn register_texture(&mut self, id: TextureId, texture: CpuTexture) -> Option<CpuTexture> {
        self.retained_texture_ids.remove(&id);
        self.textures.insert(id, texture)
    }

    /// Removes and returns the texture registered for an ID, if present.
    pub fn unregister_texture(&mut self, id: TextureId) -> Option<CpuTexture> {
        self.retained_texture_ids.remove(&id);
        self.textures.remove(&id)
    }

    /// Replays changed textures from one retained upload source. Supply a membership check
    /// when that source retires IDs. It applies only to textures installed by prior replays.
    pub fn sync_retained_textures(
        &mut self,
        live_ids: Option<impl Fn(TextureId) -> bool>,
        changed: impl IntoIterator<Item = Result<(TextureId, CpuTexture), CpuRenderError>>,
    ) -> Result<(), CpuRenderError> {
        if let Some(live) = live_ids {
            self.retained_texture_ids.retain(|&id| {
                if live(id) {
                    true
                } else {
                    self.textures.remove(&id);
                    false
                }
            });
            self.retained_texture_ids
                .shrink_to(self.retained_texture_ids.len().saturating_mul(2).max(16));
        }
        for texture in changed {
            let (id, texture) = texture?;
            self.textures.insert(id, texture);
            self.retained_texture_ids.insert(id);
        }
        Ok(())
    }

    /// Repaints the supplied logical damage. Use `FULL` on new buffers or after changing
    /// rendering resources and options, or invalidate their affected bounds explicitly.
    ///
    /// Only the outward-rounded union of damage is written. The caller retains the rest
    /// of the image and tracks buffer age when rotating through multiple targets.
    ///
    /// # Errors
    ///
    /// Returns [`CpuRenderError`] if the target or the draw list fails validation.
    pub fn render(
        &mut self,
        list: &DrawList,
        target: CpuTarget<'_>,
        damage: DamageRegion,
        fonts: &dyn FontResolver,
    ) -> Result<CpuFrameStats, CpuRenderError> {
        self.render_with_budget(list, target, damage, fonts, None)
    }

    fn render_with_budget(
        &mut self,
        list: &DrawList,
        target: CpuTarget<'_>,
        damage: DamageRegion,
        fonts: &dyn FontResolver,
        intermediate_budget: Option<u64>,
    ) -> Result<CpuFrameStats, CpuRenderError> {
        let extent = validate_target(&target)?;
        let scale = target.scale_factor;
        let mut dirty = [PixelRect::default(); DamageRegion::MAX_RECTS];
        let count = if damage.is_full() {
            dirty[0] = extent;
            usize::from(!extent.is_empty())
        } else {
            let mut count = 0;
            for rect in damage.iter() {
                let pixels = PixelRect::cover(rect, extent, scale, 0.0);
                if !pixels.is_empty() {
                    dirty[count] = pixels;
                    count += 1;
                }
            }
            count
        };
        let dirty = &dirty[..count];
        if dirty.is_empty() {
            return Ok(CpuFrameStats::default());
        }
        let mut regions = [PixelRect::default(); DamageRegion::MAX_RECTS];
        let replay = &mut regions[..count];
        let material = self.material.as_deref();
        let stats = self.scene.prepare(
            &Setup {
                list,
                fonts,
                textures: &self.textures,
                material,
                replay: dirty,
                extent,
                scale,
                backdrop: self.backdrop,
            },
            replay,
            (&mut self.glyphs, &mut self.private_glyphs),
        );
        let result = stats.and_then(|mut stats| {
            if let Some(budget) = intermediate_budget
                && raster::peak_canvas_bytes(&mut self.scene, replay) > budget
            {
                return Err(CpuRenderError::AllocationLimit);
            }
            let frame = Frame {
                list,
                scene: &self.scene,
                textures: &self.textures,
                material,
                backdrop: self.backdrop,
                clear: pixel::premultiply(self.clear),
                glyph_presentation: self.glyph_presentation,
                extent,
                scale,
                replay,
            };
            let band = Band {
                pixels: target.pixels,
                y0: 0,
                y1: extent.height(),
                stride: target.stride,
                format: target.format,
            };
            #[cfg(not(target_arch = "wasm32"))]
            let touched = native_bands(
                &frame,
                &mut self.scratch,
                &mut self.band_scratch,
                band,
                dirty,
                self.threads,
            )?;
            #[cfg(target_arch = "wasm32")]
            let touched = frame.render_band(&mut self.scratch, band, dirty)?;
            stats.pixels_touched = touched;
            Ok(stats)
        });
        // Release frame pins even after a malformed command aborts preparation.
        self.scene.masks.clear();
        result
    }

    /// Renders a world-space panel into a fresh CPU viewport using the supplied camera matrix.
    /// The logical panel is rasterized with coverage masks at its requested raster scale, then
    /// projected and composited over the renderer's clear color. Output pixels are replaced across
    /// the entire viewport. The target has no scene depth buffer, and backdrop blur commands are
    /// skipped to match `WorldSpace3D` GPU rendering. A degenerate or nonfinite projection
    /// produces the clear color.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid surface, target, draw list, or when intermediate panel and
    /// layer canvas storage exceeds the 256 MiB budget. The panel raster is also limited to
    /// 16,777,216 pixels. The target's scale factor must be positive and finite, and viewport
    /// mapping uses the target's physical dimensions.
    pub fn render_world(
        &mut self,
        list: &DrawList,
        mut target: CpuTarget<'_>,
        surface: UiSurface,
        view_projection: [[f32; 4]; 4],
        fonts: &dyn FontResolver,
    ) -> Result<CpuFrameStats, CpuRenderError> {
        let extent = validate_target(&target)?;
        let UiSurface::WorldSpace3D {
            width,
            height,
            pixels_per_unit,
            raster_scale,
            ..
        } = surface
        else {
            return Err(CpuRenderError::InvalidTarget);
        };
        if ![width, height, pixels_per_unit, raster_scale]
            .into_iter()
            .all(|value| value.is_finite() && value > 0.0)
            || !raster_scale.recip().is_finite()
        {
            return Err(CpuRenderError::InvalidTarget);
        }
        let size =
            [width, height].map(|value| (f64::from(value) * f64::from(raster_scale)).ceil() as u32);
        if u64::from(size[0]) * u64::from(size[1]) > MAX_WORLD_RASTER_PIXELS {
            return Err(CpuRenderError::InvalidTarget);
        }
        if extent.is_empty() {
            return Ok(CpuFrameStats::default());
        }
        let clear = pixel::premultiply(self.clear);
        let bounds = Rect::new(0.0, 0.0, width, height);
        let Some(plane) = surface
            .world_clip_matrix(view_projection)
            .and_then(|clip| WorldPlane::new(clip, bounds))
        else {
            composite_world(&mut target, extent, clear, None);
            return Ok(CpuFrameStats {
                pixels_touched: extent.area(),
                ..Default::default()
            });
        };
        let mut world = self.world.take().unwrap_or_default();
        let result = self
            .draw_world_raster(list, &mut world, size, raster_scale, fonts)
            .map(|mut stats| {
                let image = WorldImage {
                    pixels: &world.pixels,
                    size,
                    bounds,
                    plane,
                    scale: raster_scale,
                };
                composite_world(&mut target, extent, clear, Some(&image));
                stats.pixels_touched = extent.area();
                stats
            });
        self.world = Some(world);
        result
    }

    fn draw_world_raster(
        &mut self,
        list: &DrawList,
        world: &mut WorldRaster,
        [width, height]: [u32; 2],
        scale_factor: f32,
        fonts: &dyn FontResolver,
    ) -> Result<CpuFrameStats, CpuRenderError> {
        check_world_preflight_budget(list, [width, height], scale_factor, world)?;
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or(CpuRenderError::AllocationLimit)?;
        if len > world.pixels.capacity() {
            world
                .pixels
                .try_reserve_exact(len.saturating_sub(world.pixels.len()))
                .map_err(|_| CpuRenderError::AllocationLimit)?;
        }
        world.pixels.resize(len, 0);
        world.list.clear();
        world.list.set_font_scope(list.font_scope());
        world
            .list
            .append_remapped(
                list,
                Some((Affine2d::IDENTITY.matrix(), SnapMode::Preserve)),
                |id| id,
            )
            .map_err(|_| CpuRenderError::InvalidDrawList)?;
        // Match `fret-wgpu`'s `WorldSpace3D` contract by skipping backdrop blur commands.
        for cmd in world.list.commands_mut() {
            if let DrawCmd::BackdropBlur {
                radius, opacity, ..
            } = cmd
            {
                *radius = 0.0;
                *opacity = 0.0;
            }
        }
        if self.private_glyphs.is_none()
            && list.commands().iter().any(|cmd| {
                matches!(
                    cmd,
                    DrawCmd::GlyphRun {
                        source: GlyphRunSource::PrivateText { .. },
                        ..
                    }
                )
            })
        {
            self.private_glyphs = Some(Box::new(CpuGlyphCache::new(256 * 1024)));
        }
        self.glyphs.world_space = true;
        if let Some(cache) = &mut self.private_glyphs {
            cache.world_space = true;
        }
        let clear = std::mem::replace(&mut self.clear, Color::TRANSPARENT);
        let canvas_budget = MAX_WORLD_INTERMEDIATE_BYTES.saturating_sub(len as u64);
        let result = self.render_with_budget(
            &world.list,
            CpuTarget {
                pixels: &mut world.pixels,
                width,
                height,
                stride: width as usize * 4,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor,
            },
            DamageRegion::FULL,
            fonts,
            Some(canvas_budget),
        );
        self.clear = clear;
        self.glyphs.world_space = false;
        if let Some(cache) = &mut self.private_glyphs {
            cache.world_space = false;
        }
        world.list.clear();
        result
    }
}

fn check_world_preflight_budget(
    list: &DrawList,
    [width, height]: [u32; 2],
    scale_factor: f32,
    world: &mut WorldRaster,
) -> Result<(), CpuRenderError> {
    let panel_pixels = u64::from(width) * u64::from(height);
    let rgba8_bytes = panel_pixels.saturating_mul(4);
    let pixel_bytes = size_of::<pixel::Pixel>() as u64;
    let root_bytes = panel_pixels.saturating_mul(pixel_bytes);
    let mut peak_canvas_total = root_bytes;
    if rgba8_bytes.saturating_add(peak_canvas_total) > MAX_WORLD_INTERMEDIATE_BYTES {
        return Err(CpuRenderError::AllocationLimit);
    }
    let extent = PixelRect::new(width as usize, height as usize);
    let mut transform_depth = 0usize;
    let stack = &mut world.stack;
    let depth_peak = &mut world.depth_peak;
    stack.clear();
    depth_peak.clear();
    depth_peak.push(root_bytes);
    for command in list.commands() {
        match *command {
            DrawCmd::PushTransform(_) => transform_depth += 1,
            DrawCmd::PopTransform => {
                transform_depth = transform_depth.saturating_sub(1);
            }
            DrawCmd::PushLayer {
                opacity,
                blend_mode,
                bounds,
                effect,
            } => {
                let spatial = effect
                    .and_then(|id| list.layer_effect(id))
                    .copied()
                    .unwrap_or_default();
                let parent_pixels = stack.last().copied().unwrap_or(panel_pixels);
                let visible = pixel::unit(opacity) > 0.0 || blend_mode.clears_without_source();
                let layer_pixels = if !visible {
                    0
                } else if (!stack.is_empty() && blend_mode.clears_without_source())
                    || transform_depth > 0
                {
                    parent_pixels
                } else {
                    let covered =
                        PixelRect::cover(bounds, extent, scale_factor, spatial.outer_outset());
                    (covered.area() as u64).min(parent_pixels)
                };
                let depth = stack.len() + 1;
                let layer_bytes = layer_pixels.saturating_mul(pixel_bytes);
                if depth_peak.len() <= depth {
                    depth_peak.resize(depth + 1, 0);
                }
                if layer_bytes > depth_peak[depth] {
                    peak_canvas_total =
                        peak_canvas_total.saturating_add(layer_bytes - depth_peak[depth]);
                    depth_peak[depth] = layer_bytes;
                    if rgba8_bytes.saturating_add(peak_canvas_total) > MAX_WORLD_INTERMEDIATE_BYTES
                    {
                        return Err(CpuRenderError::AllocationLimit);
                    }
                }
                stack.push(layer_pixels);
            }
            DrawCmd::PopLayer => {
                stack.pop();
            }
            _ => {}
        }
    }
    Ok(())
}

#[derive(Default)]
struct WorldRaster {
    stack: Vec<u64>,
    depth_peak: Vec<u64>,
    list: DrawList,
    pixels: Vec<u8>,
}

struct WorldPlane {
    clip: [[f64; 4]; 4],
    inverse: [[f64; 3]; 3],
}

impl WorldPlane {
    fn new(clip: [[f32; 4]; 4], bounds: Rect) -> Option<Self> {
        if !clip.iter().flatten().all(|value| value.is_finite()) {
            return None;
        }
        // Normalize homogeneous units relative to the panel so uniform camera rescaling
        // produces identical clip-space coordinates.
        let clip = clip.map(|column| column.map(f64::from));
        let reference_w = clip[3][3]
            .abs()
            .max((clip[0][3] * f64::from(bounds.width)).abs())
            .max((clip[1][3] * f64::from(bounds.height)).abs());
        if !reference_w.is_finite() || reference_w == 0.0 {
            return None;
        }
        let clip = clip.map(|column| column.map(|value| value / reference_w));
        if !clip.iter().flatten().all(|value| value.is_finite()) {
            return None;
        }
        let forward = [
            [clip[0][0], clip[0][1], clip[0][3]],
            [clip[1][0], clip[1][1], clip[1][3]],
            [clip[3][0], clip[3][1], clip[3][3]],
        ];
        let plane = Self {
            clip,
            inverse: invert_3x3(forward)?,
        };
        let [width, height] = [bounds.width, bounds.height];
        let corners = [[0.0, 0.0], [width, 0.0], [0.0, height], [width, height]]
            .map(|[x, y]| plane.clip_zw(f64::from(x), f64::from(y)));
        // Reject panels wholly outside WebGPU clip space (`w > 0 && 0 <= z <= w`).
        if corners.iter().all(|&(_, w)| !w.is_finite() || w <= 0.0)
            || corners.iter().all(|&(z, _)| !z.is_finite() || z < 0.0)
            || corners
                .iter()
                .all(|&(z, w)| !(w - z).is_finite() || w - z < 0.0)
        {
            return None;
        }
        Some(plane)
    }

    fn unproject(&self, [ndc_x, ndc_y]: [f32; 2]) -> Option<[f32; 2]> {
        let [nx, ny] = [f64::from(ndc_x), f64::from(ndc_y)];
        let [c0, c1, c2] = self.inverse;
        let hx = c0[0] * nx + c1[0] * ny + c2[0];
        let hy = c0[1] * nx + c1[1] * ny + c2[1];
        let hw = c0[2] * nx + c1[2] * ny + c2[2];
        if !hw.is_finite() || hw == 0.0 {
            return None;
        }
        let local_x = hx / hw;
        let local_y = hy / hw;
        if !local_x.is_finite() || !local_y.is_finite() {
            return None;
        }
        let (clip_z, clip_w) = self.clip_zw(local_x, local_y);
        if !clip_z.is_finite()
            || !clip_w.is_finite()
            || clip_w <= 0.0
            || clip_z < 0.0
            || clip_z > clip_w
        {
            return None;
        }
        let local = [local_x as f32, local_y as f32];
        local.into_iter().all(f32::is_finite).then_some(local)
    }

    fn clip_zw(&self, x: f64, y: f64) -> (f64, f64) {
        let evaluate =
            |row: usize| self.clip[0][row] * x + self.clip[1][row] * y + self.clip[3][row];
        (evaluate(2), evaluate(3))
    }
}

fn invert_3x3(matrix: [[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let [x, y, t] = matrix;
    let cross = |[ax, ay, az]: [f64; 3], [bx, by, bz]: [f64; 3]| {
        [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx]
    };
    let rows = [cross(y, t), cross(t, x), cross(x, y)];
    let det: f64 = x.into_iter().zip(rows[0]).map(|(a, b)| a * b).sum();
    if !det.is_finite() || det == 0.0 {
        return None;
    }
    let columns = std::array::from_fn(|col| rows.map(|row| row[col] / det));
    columns
        .iter()
        .flatten()
        .all(|value| value.is_finite())
        .then_some(columns)
}

struct WorldImage<'a> {
    pixels: &'a [u8],
    size: [u32; 2],
    bounds: Rect,
    plane: WorldPlane,
    scale: f32,
}

impl WorldImage<'_> {
    fn sample(&self, point: [f32; 2]) -> Option<pixel::Pixel> {
        let [x, y] = self.plane.unproject(point)?;
        if !geometry::contains(self.bounds, [x, y]) {
            return None;
        }
        let [x, y] = [x, y].map(|value| value * self.scale - 0.5);
        let decode = &*pixel::SRGB8_TO_LINEAR;
        let texel = |x: i32, y: i32| {
            let x = x.clamp(0, self.size[0] as i32 - 1) as usize;
            let y = y.clamp(0, self.size[1] as i32 - 1) as usize;
            let offset = 4 * (y * self.size[0] as usize + x);
            let alpha = f32::from(self.pixels[offset + 3]) / 255.0;
            let linear = |channel: usize| decode[self.pixels[offset + channel] as usize] * alpha;
            [linear(0), linear(1), linear(2), alpha]
        };
        let (left, top) = (x.floor() as i32, y.floor() as i32);
        let (dx, dy) = (x - left as f32, y - top as f32);
        let row = |y| pixel::lerp(texel(left, y), texel(left + 1, y), dx);
        Some(pixel::lerp(row(top), row(top + 1), dy))
    }
}

fn composite_world(
    target: &mut CpuTarget<'_>,
    extent: PixelRect,
    clear: pixel::Pixel,
    image: Option<&WorldImage<'_>>,
) {
    let [dx, dy] = [target.width, target.height].map(|size| 2.0 / size as f32);
    for y in 0..extent.height() {
        let start = y * target.stride;
        let row = &mut target.pixels[start..start + extent.width() * 4];
        let ndc_y = 1.0 - (y as f32 + 0.5) * dy;
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let ndc_x = (x as f32 + 0.5) * dx - 1.0;
            let color = image
                .and_then(|image| image.sample([ndc_x, ndc_y]))
                .map_or(clear, |src| pixel::src_over(src, clear));
            let mut rgba = pixel::rgba8(pixel::dither_srgb(color, x, y));
            if target.format == CpuPixelFormat::Bgra8Srgb {
                rgba.swap(0, 2);
            }
            *pixel = rgba;
        }
    }
}

fn validate_target(target: &CpuTarget<'_>) -> Result<PixelRect, CpuRenderError> {
    let [width, height] = [target.width as usize, target.height as usize];
    let row = width.checked_mul(4).ok_or(CpuRenderError::InvalidTarget)?;
    if !target.scale_factor.is_finite() || target.scale_factor <= 0.0 || target.stride < row {
        return Err(CpuRenderError::InvalidTarget);
    }
    if width != 0 && height != 0 {
        let required = (height - 1)
            .checked_mul(target.stride)
            .and_then(|n| n.checked_add(row));
        if required.is_none_or(|n| n > target.pixels.len()) {
            return Err(CpuRenderError::InvalidTarget);
        }
    }
    Ok(PixelRect::new(width, height))
}

#[cfg(not(target_arch = "wasm32"))]
fn native_bands(
    frame: &Frame<'_>,
    scratch: &mut Scratch,
    workers: &mut Vec<Scratch>,
    band: Band<'_>,
    dirty: &[PixelRect],
    requested: usize,
) -> Result<usize, CpuRenderError> {
    use std::sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    const PIXELS_PER_BAND: usize = 65_536;
    let count = requested.min(
        dirty
            .iter()
            .map(|r| r.area())
            .fold(0_usize, usize::saturating_add)
            / PIXELS_PER_BAND,
    );
    if count < 2 {
        return frame.render_band(scratch, band, dirty);
    }
    let count = count.min(std::thread::available_parallelism().map_or(1, usize::from));
    let region = dirty
        .iter()
        .copied()
        .fold(PixelRect::default(), PixelRect::union);
    let rows = region.height().div_ceil(count);
    let count = region.height().div_ceil(rows);
    if count < 2 {
        return frame.render_band(scratch, band, dirty);
    }
    if workers.len() < count - 1 {
        workers
            .try_reserve_exact((count - 1) - workers.len())
            .map_err(|_| CpuRenderError::AllocationLimit)?;
        workers.resize_with(count - 1, Scratch::default);
    }
    let Band {
        pixels,
        stride,
        format,
        ..
    } = band;
    let jobs = Mutex::new((
        region.y0 as usize,
        &mut pixels[region.y0 as usize * stride..],
        workers[..count - 1]
            .iter_mut()
            .chain(std::iter::once(scratch)),
    ));
    let touched = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let render_bands = || {
        loop {
            if failed.load(Ordering::Relaxed) {
                break;
            }
            let (scratch, band) = {
                let mut jobs = jobs.lock().unwrap_or_else(PoisonError::into_inner);
                let (y, remaining, workers) = &mut *jobs;
                let Some(scratch) = workers.next() else { break };
                let y0 = *y;
                let y1 = (y0 + rows).min(region.y1 as usize);
                let length = ((y1 - y0) * stride).min(remaining.len());
                let (pixels, rest) = std::mem::take(remaining).split_at_mut(length);
                *remaining = rest;
                *y = y1;
                (
                    scratch,
                    Band {
                        pixels,
                        y0,
                        y1,
                        stride,
                        format,
                    },
                )
            };
            match frame.render_band(scratch, band, dirty) {
                Ok(count) => {
                    touched.fetch_add(count, Ordering::Relaxed);
                }
                Err(_) => {
                    failed.store(true, Ordering::Relaxed);
                    break;
                }
            }
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..count {
            if std::thread::Builder::new()
                .spawn_scoped(scope, render_bands)
                .is_err()
            {
                // The caller and any workers already running finish the unclaimed bands.
                break;
            }
        }
        render_bands();
    });
    if failed.into_inner() {
        Err(CpuRenderError::AllocationLimit)
    } else {
        Ok(touched.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use font_test_data::{AHEM, CBDT, NOTO_SERIF_DISPLAY_TRIMMED};
    use fret_render::{
        Affine2d, BlendMode, ClipShape, DrawCmd, FontSource, GlyphKey, GlyphRunSource,
        PositionedGlyph, SnapMode, font_resolver,
    };
    use skrifa::{FontRef, MetadataProvider};

    use super::*;

    const WIDTH: usize = 128;
    const HEIGHT: usize = 64;

    fn font_source(data: &[u8]) -> FontSource<'_> {
        FontSource::new(data, 0, &[], false, None)
    }

    fn glyph(data: &[u8], ch: char, size: f32, [x, y]: [f32; 2]) -> PositionedGlyph {
        let face = FontRef::new(data).unwrap();
        PositionedGlyph {
            key: GlyphKey {
                glyph_id: face.charmap().map(ch).unwrap().to_u32() as u16,
                size_px_q4: (size * 16.0) as u16,
                ..GlyphKey::default()
            },
            x,
            y,
        }
    }

    fn render_text(
        renderer: &mut CpuUiRenderer,
        list: &DrawList,
        fonts: &dyn FontResolver,
        pixels: &mut [u8],
        scale_factor: f32,
        damage: DamageRegion,
    ) -> CpuFrameStats {
        renderer
            .render(
                list,
                CpuTarget {
                    pixels,
                    width: WIDTH as u32,
                    height: HEIGHT as u32,
                    stride: WIDTH * 4,
                    format: CpuPixelFormat::Rgba8Srgb,
                    scale_factor,
                },
                damage,
                fonts,
            )
            .unwrap()
    }

    fn check_dirty_pixel(
        list: &DrawList,
        fonts: &dyn FontResolver,
        scale: f32,
        [x, y]: [usize; 2],
        clear: Color,
    ) -> u8 {
        let render = |damage| {
            let mut pixels = vec![17; WIDTH * HEIGHT * 4];
            let mut renderer = CpuUiRenderer::new();
            renderer.set_clear_color(clear);
            render_text(&mut renderer, list, fonts, &mut pixels, scale, damage);
            let start = (y * WIDTH + x) * 4;
            <[u8; 4]>::try_from(&pixels[start..start + 4]).unwrap()
        };
        let dirty = Rect::new(x as f32 / scale, y as f32 / scale, 1.0 / scale, 1.0 / scale);
        let expected = render(DamageRegion::FULL);
        assert_eq!(render(DamageRegion::from(dirty)), expected);
        expected[3]
    }

    #[test]
    fn full_damage_culls_offscreen_ink_and_reuses_its_bounds_before_font_lookup() {
        let mut list = DrawList::new();
        list.push_glyph_run(&[glyph(AHEM, 'A', 24.0, [1000.0, 36.0])], Color::WHITE);
        let lookups = std::cell::Cell::new(0);
        let fonts = font_resolver(|_| {
            lookups.set(lookups.get() + 1);
            Some(font_source(AHEM))
        });
        let mut pixels = vec![0; WIDTH * HEIGHT * 4];
        let mut renderer = CpuUiRenderer::new();
        for _ in 0..2 {
            let stats = render_text(
                &mut renderer,
                &list,
                &fonts,
                &mut pixels,
                1.0,
                DamageRegion::FULL,
            );
            assert_eq!(stats.missing_glyphs, 0);
            assert_eq!(lookups.get(), 1);
            assert_eq!(renderer.glyphs.rasterizations, 0);
            assert_eq!(
                renderer.glyphs.resident_bytes(),
                glyph::CLIPPED_INK_ENTRY_BYTES
            );
        }
    }

    #[test]
    fn small_disjoint_damage_does_not_rasterize_offscreen_text() {
        let glyphs = [
            glyph(AHEM, 'A', 24.0, [43.0, 36.0]),
            glyph(AHEM, 'B', 24.0, [72.0, 36.0]),
        ];
        let mut list = DrawList::new();
        list.push_glyph_run(&glyphs, Color::WHITE);
        let fonts = font_resolver(|_| Some(font_source(AHEM)));
        let mut damage = DamageRegion::from(Rect::new(6.0, 24.0, 1.0, 1.0));
        damage.add(Rect::new(115.0, 24.0, 1.0, 1.0));
        let mut pixels = vec![0; WIDTH * HEIGHT * 4];
        let mut renderer = CpuUiRenderer::new();
        let clipped_bytes = 2 * glyph::CLIPPED_INK_ENTRY_BYTES;

        for _ in 0..2 {
            let stats = render_text(&mut renderer, &list, &fonts, &mut pixels, 1.0, damage);
            assert_eq!(stats.pixels_touched, 2);
            assert_eq!(renderer.glyphs.rasterizations, 0);
            assert_eq!(renderer.glyphs.resident_bytes(), clipped_bytes);
        }

        let mut stroked = DrawList::new();
        let run = stroked.append_glyphs_at(&glyphs, [0.0; 2]);
        stroked.push_glyph_pass(run, Color::WHITE, [0.0; 2], 6.0);
        render_text(&mut renderer, &stroked, &fonts, &mut pixels, 1.0, damage);
        assert_eq!(renderer.glyphs.rasterizations, 0);
        let clipped_before_masks = renderer.glyphs.resident_bytes();

        render_text(
            &mut renderer,
            &list,
            &fonts,
            &mut pixels,
            1.0,
            DamageRegion::FULL,
        );
        assert_eq!(renderer.glyphs.rasterizations, 2);
        assert!(pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0));

        list.clear();
        list.push_glyph_run(&glyphs[..1], Color::WHITE);
        render_text(&mut renderer, &list, &fonts, &mut pixels, 1.0, damage);
        // The masks have the same size. The offscreen hit must leave A as the oldest.
        let one_mask = (renderer.glyphs.resident_bytes() - clipped_before_masks) / 2;
        renderer.glyphs.set_max_bytes(one_mask);
        list.clear();
        list.push_glyph_run(&glyphs[1..], Color::WHITE);
        render_text(
            &mut renderer,
            &list,
            &fonts,
            &mut pixels,
            1.0,
            DamageRegion::FULL,
        );
        assert_eq!(renderer.glyphs.rasterizations, 2);
    }

    #[test]
    fn private_text_under_an_empty_or_disjoint_clip_skips_font_resolution() {
        let lookups = Cell::new(0);
        let fonts = font_resolver(|_| {
            lookups.set(lookups.get() + 1);
            Some(font_source(AHEM))
        });
        let mut pixels = vec![0; WIDTH * HEIGHT * 4];
        let mut renderer = CpuUiRenderer::new();
        for clip in [Rect::default(), Rect::new(41.0, 0.0, 44.0, 64.0)] {
            let mut list = DrawList::new();
            list.push(DrawCmd::PushClip(ClipShape::rect(clip)));
            list.append_glyphs_at(&[glyph(AHEM, 'A', 14.0, [52.0, 36.0])], [0.0; 2]);
            list.push_glyph_pass(
                GlyphRunSource::PrivateText { start: 0, count: 1 },
                Color::WHITE,
                [0.0; 2],
                0.0,
            );
            list.push(DrawCmd::PopClip);
            let damage = DamageRegion::from(Rect::new(6.0, 24.0, 1.0, 1.0));
            render_text(&mut renderer, &list, &fonts, &mut pixels, 1.0, damage);
            assert_eq!(lookups.get(), 0);
            assert!(renderer.private_glyphs.is_none());
        }
    }

    #[test]
    fn dirty_text_uses_ink_bearing_instead_of_its_pen() {
        let font = NOTO_SERIF_DISPLAY_TRIMMED;
        let fonts = font_resolver(|_| Some(font_source(font)));
        let mut list = DrawList::new();
        list.push_glyph_run(&[glyph(font, 'j', 80.0, [40.0, 44.0])], Color::WHITE);
        assert!(check_dirty_pixel(&list, &fonts, 1.0, [39, 62], Color::TRANSPARENT) > 0);
    }

    #[test]
    fn dirty_text_keeps_transformed_fill_and_stroke_ink() {
        let fonts = font_resolver(|_| Some(font_source(AHEM)));
        let transform = Affine2d::from_cols([1.0, 0.5], [-0.5, 1.0], [14.25, 1.5]);
        for (stroke, pixel) in [(0.0, [29, 32]), (6.0, [25, 30])] {
            let mut list = DrawList::new();
            list.push_transform_with_snap(transform.matrix(), SnapMode::Preserve);
            let run = list.append_glyphs_at(&[glyph(AHEM, 'A', 24.0, [14.0, 24.0])], [0.0; 2]);
            list.push_glyph_pass(run, Color::WHITE, [2.0, 1.0], stroke);
            list.push(DrawCmd::PopTransform);
            assert!(check_dirty_pixel(&list, &fonts, 1.25, pixel, Color::TRANSPARENT) > 0);
        }
    }

    #[test]
    fn dirty_backdrop_replays_text_in_its_halo() {
        let fonts = font_resolver(|_| Some(font_source(AHEM)));
        let mut list = DrawList::new();
        list.push_glyph_run(&[glyph(AHEM, 'A', 24.0, [48.0, 36.0])], Color::WHITE);
        list.push(DrawCmd::BackdropBlur {
            bounds: Rect::new(45.0, 24.0, 1.0, 1.0),
            corners: Default::default(),
            radius: 4.0,
            opacity: 1.0,
            saturation: 1.0,
        });
        assert!(check_dirty_pixel(&list, &fonts, 1.0, [45, 24], Color::TRANSPARENT) > 0);
    }

    #[test]
    fn dirty_text_without_outline_bounds_replays_bitmap_ink() {
        let fonts = font_resolver(|_| Some(font_source(CBDT)));
        let mut list = DrawList::new();
        list.push_glyph_run(&[glyph(CBDT, '😀', 32.0, [32.0, 42.0])], Color::WHITE);
        assert!(check_dirty_pixel(&list, &fonts, 1.0, [45, 29], Color::TRANSPARENT) > 0);
    }

    #[test]
    fn dirty_destination_mask_keeps_its_bounds_from_offscreen_text() {
        let fonts = font_resolver(|_| Some(font_source(AHEM)));
        let mut list = DrawList::new();
        list.push(DrawCmd::PushLayer {
            opacity: 1.0,
            blend_mode: BlendMode::DstIn,
            bounds: Rect::new(8.0, 0.0, 2.0, 64.0),
            effect: None,
        });
        list.push_glyph_run(&[glyph(AHEM, 'A', 24.0, [80.0, 40.0])], Color::WHITE);
        list.push(DrawCmd::PopLayer);
        assert_eq!(
            check_dirty_pixel(&list, &fonts, 1.0, [40, 24], Color::WHITE),
            0
        );
    }
}
