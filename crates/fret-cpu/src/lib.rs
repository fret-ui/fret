//! A hostless software rasterizer for [`fret_render::DrawList`].
//!
//! Repaint logical damage into caller-owned sRGB pixels. The
//! renderer replays each damaged area from its clear color in linear light.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod blur;
mod clip;
mod geometry;
mod glyph;
pub mod liquid_glass;
mod pixel;
mod quad;
mod raster;
mod scene;
mod scroll;
pub use scroll::scroll_pixels;
mod span;
pub mod studio_materials;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support;
mod texture;
#[cfg(not(target_arch = "wasm32"))]
mod threads;
mod upscale;
pub use upscale::blit_integer_upscale;
mod world;

use std::{fmt, sync::Arc};

use fret_render::{
    Color, ColorTransfer, DamageRegion, DrawList, FontResolver, MaterialId, Rect, TextureId,
    glyph::{DEFAULT_GLYPH_DISPLAY_TRANSFER, GammaParams},
};
use rustc_hash::FxHashSet;

pub use glyph::CpuGlyphCache;
pub use liquid_glass::{
    LIQUID_GLASS_FLAG_CAUSTIC_SHADOW, LIQUID_GLASS_MATERIAL, LIQUID_GLASS_MORPH_MATERIAL,
    LIQUID_GLASS_MORPH_MAX_SHAPES, LIQUID_GLASS_SHADOW_PADDING, LiquidGlassCapsule,
    LiquidGlassCpuMaterial, LiquidGlassMorphCpuMaterial, LiquidGlassMorphGroup, LiquidGlassParams,
};
pub use studio_materials::{SV_MATERIAL, StudioColorPickerCpuMaterial, register_studio_materials};
pub use texture::{CpuSampler, CpuTexture, CpuTextureAddress, CpuTextureFilter};

use geometry::PixelRect;
use raster::{Band, Frame, Scratch};
use scene::Setup;
use world::WorldRaster;

/// Storage format of an sRGB software target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CpuPixelFormat {
    /// Red, green, blue, and alpha bytes in that order.
    #[default]
    Rgba8Srgb,
    /// Blue, green, red, and alpha bytes in that order.
    Bgra8Srgb,
    /// Native-endian `0x00RRGGBB` words, composited over black in linear light.
    Xrgb8888,
    /// Opaque `[B, G, R, 255]` bytes for native presentation. As with
    /// [`Self::Xrgb8888`], RGB is composited over black in linear light.
    Bgrx8Srgb,
}

#[derive(Debug)]
enum Pixels<'a> {
    Bytes(&'a mut [u8]),
    Words(&'a mut [u32]),
}

/// Caller-owned pixels and row padding. RGBA and BGRA use straight alpha.
#[derive(Debug)]
pub struct CpuTarget<'a> {
    pixels: Pixels<'a>,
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
            pixels: Pixels::Bytes(pixels),
            width,
            height,
            stride,
            format,
            scale_factor,
        }
    }

    /// Wraps native-endian `0x00RRGGBB` pixels without copying or casting.
    /// The input stride is in words. [`Self::stride`] always returns bytes.
    pub const fn from_xrgb32(
        pixels: &'a mut [u32],
        width: u32,
        height: u32,
        stride_pixels: usize,
        scale_factor: f32,
    ) -> Self {
        Self {
            pixels: Pixels::Words(pixels),
            width,
            height,
            // An unaligned sentinel fails validation even on empty targets.
            stride: match stride_pixels.checked_mul(4) {
                Some(bytes) => bytes,
                None => usize::MAX,
            },
            format: CpuPixelFormat::Xrgb8888,
            scale_factor,
        }
    }

    /// Top-to-bottom byte storage, empty for [`Self::from_xrgb32`].
    pub const fn pixels(&self) -> &[u8] {
        match &self.pixels {
            Pixels::Bytes(p) => p,
            Pixels::Words(_) => &[],
        }
    }

    /// Mutable byte storage, empty for [`Self::from_xrgb32`].
    pub const fn pixels_mut(&mut self) -> &mut [u8] {
        match &mut self.pixels {
            Pixels::Bytes(p) => p,
            Pixels::Words(_) => &mut [],
        }
    }

    /// Top-to-bottom word storage, empty for [`Self::new`].
    pub const fn pixels_u32(&self) -> &[u32] {
        match &self.pixels {
            Pixels::Words(p) => p,
            Pixels::Bytes(_) => &[],
        }
    }

    /// Mutable word storage, empty for [`Self::new`].
    pub const fn pixels_u32_mut(&mut self) -> &mut [u32] {
        match &mut self.pixels {
            Pixels::Words(p) => p,
            Pixels::Bytes(_) => &mut [],
        }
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
    ///
    /// The renderer premultiplies the returned color, scales it by clip coverage and the
    /// command's opacity (and any enclosing layer opacity when the layer resolves), and
    /// composites it with source-over blending. Implementations should not multiply their
    /// output alpha by [`CpuMaterialSample::opacity`], which is supplied solely as
    /// read-only context.
    fn sample(&self, sample: CpuMaterialSample<'_>) -> Color;

    /// Logical blur radius requested beneath draws of this material.
    ///
    /// Returning `0.0` (the default) performs no extra blur work and supplies the exact
    /// unblurred destination pixel in [`CpuMaterialSample::backdrop`]. Negative or
    /// non-finite values are treated as `0.0`.
    ///
    /// When positive and finite, the renderer follows the active [`BackdropPolicy`]:
    /// [`BackdropPolicy::Blur`] filters earlier draws with the separable linear box
    /// kernel (expanding replay halos across tile and damage boundaries), while
    /// [`BackdropPolicy::TintedFallback`] skips blurring and composites the fallback tint
    /// over the unblurred destination pixel before passing it in
    /// [`CpuMaterialSample::backdrop`].
    fn backdrop_blur_radius(&self, _material: MaterialId) -> f32 {
        0.0
    }

    /// Logical outward padding around the draw command's nominal `bounds`.
    ///
    /// Negative or non-finite values are treated as `0.0`. When positive, the renderer
    /// expands culling, tile binning, damage replay, backdrop capture, and pixel
    /// iteration by this distance in the command's local logical coordinate space, while
    /// keeping [`CpuMaterialSample::bounds`] at the nominal unpadded rectangle.
    fn padding(&self, _material: MaterialId) -> f32 {
        0.0
    }
}

/// Per-pixel context passed to [`CpuMaterialHook::sample`].
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct CpuMaterialSample<'a> {
    /// Material selected by the draw command.
    pub material: MaterialId,
    /// Nominal draw bounds in the command's local logical coordinate space.
    ///
    /// When [`CpuMaterialHook::padding`] is positive, [`Self::point`] may lie outside
    /// this rectangle by up to the padding distance.
    pub bounds: Rect,
    /// Sample center in the command's local logical coordinate space.
    pub point: [f32; 2],
    /// Material bytes borrowed from the draw list.
    pub payload: &'a [u8],
    /// Vertex count carried by the original draw command.
    pub vertex_count: u32,
    /// Straight linear RGBA of the pixel already painted beneath this sample, or the
    /// pre-blurred (or fallback-tinted) backdrop pixel when
    /// [`CpuMaterialHook::backdrop_blur_radius`] is positive.
    ///
    /// Fully transparent pixels report [`Color::TRANSPARENT`].
    pub backdrop: Color,
    /// Straight linear RGBA of the unblurred destination pixel already painted beneath
    /// this sample, captured immediately before [`CpuMaterialHook::backdrop_blur_radius`]
    /// filtering or fallback tinting is applied.
    ///
    /// Allows optical materials (such as clear Liquid Glass with low `frost`) to blend
    /// between sharp and blurred backdrop layers without losing interior clarity.
    /// Fully transparent pixels report [`Color::TRANSPARENT`].
    pub backdrop_raw: Color,
    /// Frame animation time in seconds from [`CpuUiRenderer::time_seconds`].
    pub time_seconds: f32,
    /// Physical pixels per logical draw-list coordinate unit.
    pub scale_factor: f32,
    /// Effective inherited layer and command opacity in `[0.0, 1.0]`, passed as
    /// read-only context.
    ///
    /// The renderer applies command opacity, enclosing layer opacity, and clip coverage
    /// automatically when compositing the color returned by [`CpuMaterialHook::sample`];
    /// hooks should not multiply their output alpha by this field.
    pub opacity: f32,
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
///
/// # GPU-Only / CPU-Fallback Boundary
///
/// `CpuUiRenderer` provides deterministic software rasterization and graceful fallback for
/// headless testing and software hosts. The following GPU shader features are intentionally
/// GPU-only on `fret-wgpu` and fall back cleanly on CPU:
/// - [`fret_render::TextRenderMode::PixelCrisp`] `world_aa` projected box antialiasing (falls back
///   to standard crisp/coverage glyph rasterization).
/// - [`fret_render::GlyphPaintRecord`] distance effects (`shadow_blur_px`, `glow_px`) and custom
///   glyph materials (`material_id`, `material_payload`) (fall back to solid-tinted glyph coverage).
pub struct CpuUiRenderer {
    glyphs: CpuGlyphCache,
    private_glyphs: Option<Box<CpuGlyphCache>>,
    frame: Arc<Frame>,
    retained_texture_ids: FxHashSet<TextureId>,
    scratch: Scratch,
    #[cfg(not(target_arch = "wasm32"))]
    pool: threads::BandPool,
    threads: usize,
    backdrop: BackdropPolicy,
    clear: Color,
    time_seconds: f32,
    crisp_edges: bool,
    glyph_presentation: (GammaParams, ColorTransfer),
    studio_material_id: Option<MaterialId>,
    world: Option<Box<WorldRaster>>,
}

impl fmt::Debug for CpuUiRenderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CpuUiRenderer")
            .field("textures", &self.frame.textures.len())
            .field("glyph_bytes", &self.glyphs.resident_bytes())
            .field("threads", &self.threads)
            .field("backdrop", &self.backdrop)
            .field("clear", &self.clear)
            .field("time_seconds", &self.time_seconds)
            .finish_non_exhaustive()
    }
}

impl Default for CpuUiRenderer {
    fn default() -> Self {
        Self {
            glyphs: CpuGlyphCache::default(),
            private_glyphs: None,
            frame: Arc::default(),
            retained_texture_ids: FxHashSet::default(),
            scratch: Scratch::default(),
            #[cfg(not(target_arch = "wasm32"))]
            pool: threads::BandPool::default(),
            threads: 1,
            backdrop: BackdropPolicy::Blur,
            clear: Color::TRANSPARENT,
            time_seconds: 0.0,
            crisp_edges: false,
            glyph_presentation: (
                GammaParams::platform_default(),
                DEFAULT_GLYPH_DISPLAY_TRANSFER,
            ),
            studio_material_id: None,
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
        #[cfg(not(target_arch = "wasm32"))]
        if self.threads == 1 {
            self.pool = threads::BandPool::default();
        }
    }

    /// Uses up to four available native threads on large redraws, or one on WebAssembly.
    pub fn set_auto_threads(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.set_threads(
            std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(4),
        );
        #[cfg(target_arch = "wasm32")]
        self.set_threads(1);
    }

    /// Selects a backdrop policy for future renders. Invalidate affected buffers after a change.
    pub fn set_backdrop_policy(&mut self, policy: BackdropPolicy) {
        self.backdrop = policy;
    }

    /// Changes the starting color for damaged pixels. Invalidate buffers after a change.
    pub fn set_clear_color(&mut self, color: Color) {
        self.clear = color;
    }

    /// Disables 1px anti-aliasing fringes on rounded shapes, borders, lines, and clips
    /// for pixel-art parity with `fret_wgpu::PrepareConfig::with_crisp_edges`.
    /// Invalidate affected buffers after a change.
    pub fn set_crisp_edges(&mut self, enabled: bool) {
        self.crisp_edges = enabled;
    }

    /// Reports whether hard-edge pixel-art rasterization is enabled.
    pub const fn crisp_edges(&self) -> bool {
        self.crisp_edges
    }

    /// Tunes grayscale text presentation. Invalidate affected buffers after a change.
    pub fn set_glyph_presentation(&mut self, gamma: GammaParams, transfer: ColorTransfer) {
        if gamma.is_valid() {
            self.glyph_presentation = (gamma, transfer);
        }
    }

    /// Installs a software material hook, or clears it with `None`.
    pub fn set_material_hook(&mut self, hook: Option<Box<dyn CpuMaterialHook>>) {
        self.studio_material_id = None;
        unique(&mut self.frame).material = hook;
    }

    pub(crate) fn install_studio_materials(&mut self) -> MaterialId {
        if let Some(id) = self.studio_material_id {
            return id;
        }
        let existing = unique(&mut self.frame).material.take();
        let (id, hook): (MaterialId, Box<dyn CpuMaterialHook>) = match existing {
            Some(prev) => {
                let mut next = 1u32;
                while prev.supports(MaterialId(next)) {
                    match next.checked_add(1) {
                        Some(candidate) => next = candidate,
                        None => {
                            let id = MaterialId(1);
                            unique(&mut self.frame).material =
                                Some(Box::new(StudioColorPickerCpuMaterial::new(id)));
                            self.studio_material_id = Some(id);
                            return id;
                        }
                    }
                }
                let id = MaterialId(next);
                (
                    id,
                    Box::new(studio_materials::ChainedMaterialHook {
                        primary: StudioColorPickerCpuMaterial::new(id),
                        fallback: prev,
                    }),
                )
            }
            None => {
                let id = MaterialId(1);
                (id, Box::new(StudioColorPickerCpuMaterial::new(id)))
            }
        };
        unique(&mut self.frame).material = Some(hook);
        self.studio_material_id = Some(id);
        id
    }

    /// Sets the frame animation time in seconds forwarded to
    /// [`CpuMaterialSample::time_seconds`]. Non-finite values are sanitized to `0.0`.
    pub fn set_time_seconds(&mut self, time_seconds: f32) {
        self.time_seconds = if time_seconds.is_finite() {
            if time_seconds == 0.0 {
                0.0
            } else {
                time_seconds
            }
        } else {
            0.0
        };
    }

    /// Returns the frame animation time in seconds forwarded to custom material hooks.
    pub const fn time_seconds(&self) -> f32 {
        self.time_seconds
    }

    /// Configures the shared public cache. Secret text uses a separate 256 KiB cache.
    pub fn glyph_cache_mut(&mut self) -> &mut CpuGlyphCache {
        &mut self.glyphs
    }

    /// Registers pixels for an ID and returns the previous texture, if any.
    pub fn register_texture(&mut self, id: TextureId, texture: CpuTexture) -> Option<CpuTexture> {
        self.retained_texture_ids.remove(&id);
        unique(&mut self.frame).textures.insert(id, texture)
    }

    /// Removes and returns the texture registered for an ID, if present.
    pub fn unregister_texture(&mut self, id: TextureId) -> Option<CpuTexture> {
        self.retained_texture_ids.remove(&id);
        unique(&mut self.frame).textures.remove(&id)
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
                    unique(&mut self.frame).textures.remove(&id);
                    false
                }
            });
            self.retained_texture_ids
                .shrink_to(self.retained_texture_ids.len().saturating_mul(2).max(16));
        }
        for texture in changed {
            let (id, texture) = texture?;
            unique(&mut self.frame).textures.insert(id, texture);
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
        world_budget: Option<u64>,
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
        if count == 0 {
            return Ok(CpuFrameStats::default());
        }
        // Keep the guard live through preparation and all band joins.
        struct FramePins<'a>(&'a mut Arc<Frame>);
        impl Drop for FramePins<'_> {
            fn drop(&mut self) {
                if let Some(frame) = Arc::get_mut(self.0) {
                    frame.scene.masks.clear();
                }
            }
        }
        let pins = FramePins(&mut self.frame);
        let frame = unique(pins.0);
        frame.scale = scale;
        frame.extent = extent;
        frame.clear = if world_budget.is_some() {
            [0.0; 4]
        } else {
            pixel::premultiply(self.clear)
        };
        frame.glyph_presentation = self.glyph_presentation;
        frame.backdrop = self.backdrop;
        frame.time_seconds = self.time_seconds;
        frame.crisp_edges = self.crisp_edges;
        frame.dirty = dirty;
        frame.count = count;
        let replay = &mut frame.replay[..count];
        let stats = frame.scene.prepare(
            &Setup {
                list,
                fonts,
                world: world_budget.is_some(),
                clear: self.clear,
                textures: &frame.textures,
                material: frame.material.as_deref(),
                replay: &dirty[..count],
                extent,
                scale,
                backdrop: self.backdrop,
            },
            replay,
            (&mut self.glyphs, &mut self.private_glyphs),
        );
        let stats = stats.and_then(|stats| {
            let Some(budget) = world_budget else {
                return Ok((stats, self.threads));
            };
            let peak = raster::peak_canvas_bytes(&mut self.scratch, &frame.scene, replay)?;
            if peak > budget {
                return Err(CpuRenderError::AllocationLimit);
            }
            // Each worker may replay a complete spatial crop in addition to
            // its packed output. Bound even that worst case by the panel cap.
            let extra = peak + extent.area() as u64 * 4;
            let threads = self.threads.min(1 + ((budget - peak) / extra) as usize);
            Ok((stats, threads))
        });
        stats.and_then(|(mut stats, threads)| {
            let band = Band {
                pixels: target.pixels,
                x0: 0,
                y0: 0,
                y1: extent.height(),
                stride: target.stride,
                format: target.format,
            };
            #[cfg(not(target_arch = "wasm32"))]
            let touched = self.pool.render(pins.0, &mut self.scratch, band, threads)?;
            #[cfg(target_arch = "wasm32")]
            let touched = {
                let _ = threads;
                pins.0.render_band(&mut self.scratch, band)?
            };
            stats.pixels_touched = touched;
            Ok(stats)
        })
    }
}

fn unique(frame: &mut Arc<Frame>) -> &mut Frame {
    Arc::get_mut(frame).expect("all band workers release the frame before returning")
}

fn validate_target(target: &CpuTarget<'_>) -> Result<PixelRect, CpuRenderError> {
    let [width, height] = [target.width as usize, target.height as usize];
    let row = width.checked_mul(4).ok_or(CpuRenderError::InvalidTarget)?;
    if !target.scale_factor.is_finite() || target.scale_factor <= 0.0 || target.stride < row {
        return Err(CpuRenderError::InvalidTarget);
    }
    let available = match &target.pixels {
        Pixels::Bytes(p) => p.len(),
        Pixels::Words(p) if target.stride.is_multiple_of(4) => p.len() * 4,
        Pixels::Words(_) => return Err(CpuRenderError::InvalidTarget),
    };
    if width != 0 && height != 0 {
        let required = (height - 1)
            .checked_mul(target.stride)
            .and_then(|n| n.checked_add(row));
        if required.is_none_or(|n| n > available) {
            return Err(CpuRenderError::InvalidTarget);
        }
    }
    Ok(PixelRect::new(width, height))
}

#[cfg(test)]
mod tests;
