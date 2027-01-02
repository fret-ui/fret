#![forbid(unsafe_code)]
use std::{
    cell::{Cell, RefCell},
    collections::{HashSet, VecDeque},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

use fret_cpu::CpuTexture;
use fret_render::{ColorTransfer, DamageRegion, TextureId};
use fret_wgpu::{
    BackdropSource, BatchBreakReason, ExternalTextureDesc, PassTargetKey, SdrPresentationAlpha,
    TextureSamplerDesc, UiPassState, UiRenderPass, WgpuUiRenderer,
};
use wasm_bindgen::{Clamped, JsCast, prelude::*};
#[path = "canvas_device.rs"]
mod canvas_device;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ImageData};

use crate::{
    error,
    frame::{CpuFrame, PresentableFrame, Size},
};

#[wasm_bindgen]
pub struct DrawStats {
    pub draw_calls: u32,
    pub pso_switches: Option<u32>,
}

#[wasm_bindgen]
pub struct CpuPresenter {
    canvas: HtmlCanvasElement,
    context: CanvasRenderingContext2d,
    pub(crate) frame: CpuFrame,
    rect_pixels: Vec<u8>,
    registered_textures: HashSet<TextureId>,
}

#[wasm_bindgen]
impl CpuPresenter {
    #[wasm_bindgen(constructor)]
    pub fn new(canvas: HtmlCanvasElement) -> Result<Self, JsError> {
        let context = canvas
            .get_context("2d")
            .map_err(|e| error(format!("{e:?}")))?
            .and_then(|context| context.dyn_into().ok())
            .ok_or_else(|| error("Canvas2D context unavailable"))?;
        Ok(Self {
            canvas,
            context,
            frame: CpuFrame::default(),
            rect_pixels: Vec::new(),
            registered_textures: HashSet::new(),
        })
    }

    pub fn invalidate(&mut self) {
        self.frame.last = None;
    }
}

impl CpuPresenter {
    #[allow(dead_code)]
    pub(crate) fn sync_textures<'a>(
        &mut self,
        textures: impl Iterator<Item = (TextureId, [u32; 2], &'a [u8])>,
    ) -> Result<(), JsError> {
        for (id, size, rgba) in textures {
            if self.registered_textures.contains(&id) {
                continue;
            }
            let cpu_tex = CpuTexture::from_rgba8(size[0], size[1], rgba).map_err(error)?;
            self.frame.register_texture(id, cpu_tex);
            self.registered_textures.insert(id);
        }
        Ok(())
    }

    pub(crate) fn present_frame(
        &mut self,
        mut frame: PresentableFrame<'_>,
    ) -> Result<Option<DrawStats>, JsError> {
        let [width, height] = frame.size.pixels;
        if self.canvas.width() != width || self.canvas.height() != height {
            self.invalidate();
            self.canvas.set_width(width);
            self.canvas.set_height(height);
        }
        let Some(commands) = self.frame.render(&mut frame).map_err(error)? else {
            return Ok(None);
        };
        if let Err(e) = self.put_pixels(frame.size, frame.damage) {
            self.invalidate();
            return Err(e);
        }
        Ok(Some(DrawStats {
            draw_calls: commands as u32,
            pso_switches: None,
        }))
    }

    fn put_pixels(&mut self, size: Size, damage: DamageRegion) -> Result<(), JsError> {
        let put = |bytes: &[u8], [w, h]: [u32; 2], x, y| {
            let image = ImageData::new_with_u8_clamped_array_and_sh(Clamped(bytes), w, h)
                .map_err(|e| error(format!("{e:?}")))?;
            self.context
                .put_image_data(&image, x, y)
                .map_err(|e| error(format!("{e:?}")))
        };
        if damage.is_full() {
            return put(&self.frame.pixels, size.pixels, 0., 0.);
        }
        let stride = size.pixels[0] as usize * 4;
        for [x, y, width, height] in pixel_rects(&damage, size.pixels, size.scale) {
            let row_bytes = width as usize * 4;
            self.rect_pixels.clear();
            self.rect_pixels
                .try_reserve(row_bytes * height as usize)
                .map_err(error)?;
            let offset = y as usize * stride + x as usize * 4;
            for row in 0..height as usize {
                let start = offset + row * stride;
                self.rect_pixels
                    .extend_from_slice(&self.frame.pixels[start..start + row_bytes]);
            }
            put(
                &self.rect_pixels,
                [width, height],
                f64::from(x),
                f64::from(y),
            )?;
        }
        Ok(())
    }
}

fn pixel_rects(
    damage: &DamageRegion,
    [w, h]: [u32; 2],
    scale: f32,
) -> impl Iterator<Item = [u32; 4]> + '_ {
    damage.iter().filter_map(move |rect| {
        // Match the rasterizer's outward rounding at fractional scales.
        let edge = |value| f64::from(value) * f64::from(scale);
        let x = (edge(rect.x).floor() as u32).min(w);
        let y = (edge(rect.y).floor() as u32).min(h);
        let right = (edge(rect.x + rect.width).ceil() as u32).min(w);
        let bottom = (edge(rect.y + rect.height).ceil() as u32).min(h);
        let width = right.saturating_sub(x);
        let height = bottom.saturating_sub(y);
        (width != 0 && height != 0).then_some([x, y, width, height])
    })
}

struct SharedGpuState {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: RefCell<WgpuUiRenderer>,
    queued_textures: RefCell<HashSet<TextureId>>,
    upload_queue: RefCell<VecDeque<(TextureId, ExternalTextureDesc)>>,
    upload_task_active: Cell<bool>,
    textures_generation: Cell<u64>,
    lost: Arc<AtomicBool>,
    device_error: Arc<AtomicBool>,
}

impl SharedGpuState {
    fn check(&self) -> Result<(), JsError> {
        if self.lost.load(Relaxed) {
            return Err(error("WebGPU device lost"));
        }
        if self.device_error.load(Relaxed) {
            return Err(error("WebGPU reported an uncaptured device error"));
        }
        Ok(())
    }
}

#[wasm_bindgen]
pub struct GpuPresenter {
    surface: wgpu::Surface<'static>,
    shared: Rc<SharedGpuState>,
    config: wgpu::SurfaceConfiguration,
    target: PassTargetKey,
    pass: UiPassState,
    last: Option<(u64, Size, u64, u64)>,
    configured: bool,
}

#[wasm_bindgen]
impl GpuPresenter {
    pub async fn create(canvas: HtmlCanvasElement) -> Result<GpuPresenter, JsError> {
        Self::create_with_wake(canvas, None).await
    }

    pub fn create_shared(&self, canvas: HtmlCanvasElement) -> Result<GpuPresenter, JsError> {
        self.shared.check()?;
        let surface = self
            .shared
            .instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
            .map_err(error)?;
        Self::bind(Rc::clone(&self.shared), surface)
    }

    pub fn invalidate(&mut self) {
        self.last = None;
        self.configured = false;
    }

    pub fn needs_retry(&self) -> bool {
        !self.configured
            || self.pass.has_deferred_glyphs()
            || self.shared.upload_task_active.get()
            || !self.shared.upload_queue.borrow().is_empty()
    }
}

impl GpuPresenter {
    #[allow(dead_code)]
    pub(crate) async fn create_with_wake(
        canvas: HtmlCanvasElement,
        on_invalidate: Option<js_sys::Function>,
    ) -> Result<GpuPresenter, JsError> {
        let (instance, surface, adapter, device, queue) = canvas_device::create(canvas).await?;
        let lost = Arc::new(AtomicBool::new(false));
        let notified = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&lost);
        let wake_once = Arc::clone(&notified);
        let wake_lost = on_invalidate.clone();
        device.set_device_lost_callback(move |_, _| {
            signal.store(true, Relaxed);
            if !wake_once.swap(true, Relaxed)
                && let Some(callback) = wake_lost.as_ref()
            {
                let _ = callback.call0(&JsValue::NULL);
            }
        });
        let device_error = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&device_error);
        let wake_once = notified;
        let wake_error = on_invalidate;
        device.on_uncaptured_error(Arc::new(move |_| {
            signal.store(true, Relaxed);
            if !wake_once.swap(true, Relaxed)
                && let Some(callback) = wake_error.as_ref()
            {
                let _ = callback.call0(&JsValue::NULL);
            }
        }));
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let renderer = WgpuUiRenderer::new(&device, &adapter).map_err(error)?;
        let shared = Rc::new(SharedGpuState {
            instance,
            adapter,
            device,
            queue,
            renderer: RefCell::new(renderer),
            queued_textures: RefCell::new(HashSet::new()),
            upload_queue: RefCell::new(VecDeque::new()),
            upload_task_active: Cell::new(false),
            textures_generation: Cell::new(0),
            lost,
            device_error,
        });
        let presenter = Self::bind(shared, surface)?;
        if let Some(failure) = validation.pop().await {
            return Err(error(failure));
        }
        Ok(presenter)
    }

    #[allow(dead_code)]
    pub(crate) fn check_device(&self) -> Result<(), JsError> {
        self.shared.check()
    }

    // Setup can span async texture validation, before any secondary surface shares the device.
    #[allow(dead_code)]
    pub(crate) fn setup_resources(
        &mut self,
    ) -> Result<(&wgpu::Device, &mut WgpuUiRenderer), JsError> {
        let shared =
            Rc::get_mut(&mut self.shared).ok_or_else(|| error("GPU presenter already shared"))?;
        Ok((&shared.device, shared.renderer.get_mut()))
    }

    #[allow(dead_code)]
    pub(crate) fn update_texture(
        &self,
        id: fret_render::TextureId,
        write: impl FnOnce(&wgpu::Queue),
    ) {
        write(&self.shared.queue);
        self.shared.renderer.borrow().mark_texture_updated(id);
    }

    fn bind(shared: Rc<SharedGpuState>, surface: wgpu::Surface<'static>) -> Result<Self, JsError> {
        let adapter = &shared.adapter;
        let capabilities = surface.get_capabilities(adapter);
        let mut config = surface
            .get_default_config(adapter, 1, 1)
            .ok_or_else(|| error("WebGPU canvas format unavailable"))?;
        // wgpu's WebGPU backend currently reports only `RENDER_ATTACHMENT` in
        // `SurfaceCapabilities::usages`, even though WebGPU canvas formats
        // support `COPY_SRC` and `WebSurface::configure` forwards `config.usage`.
        config.usage |= wgpu::TextureUsages::COPY_SRC;
        config.alpha_mode = transparent_alpha_mode(&capabilities.alpha_modes);
        let premultiplied = config.alpha_mode == wgpu::CompositeAlphaMode::PreMultiplied;
        let srgb = config.format.add_srgb_suffix();
        let srgb_view = !premultiplied
            && srgb != config.format
            && adapter
                .get_texture_format_features(srgb)
                .allowed_usages
                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT);
        if srgb_view {
            config.view_formats.push(srgb);
        }
        let renderer = shared.renderer.borrow();
        let alpha = presentation_alpha(config.alpha_mode);
        let can_linear_sdr =
            supports_linear_sdr_presentation(srgb_view, renderer.capabilities().rgba16float);
        let (pass, target) = if let Some(pass) = can_linear_sdr
            .then(|| {
                renderer.create_sdr_surface_pass_state_with_alpha(
                    config.format,
                    [config.width, config.height],
                    srgb_view,
                    alpha,
                )
            })
            .flatten()
        {
            (pass, PassTargetKey::new(config.format))
        } else {
            let format = config
                .view_formats
                .first()
                .copied()
                .unwrap_or(config.format);
            let mut pass = renderer.create_pass_state();
            if premultiplied && !format.has_srgb_suffix() {
                // Fallback when linear SDR presentation is unsupported: the browser
                // composites premultiplied sRGB canvas values, so encode straight RGB
                // in the shaders before multiplying by alpha on the unorm view.
                pass.set_target_encoding(ColorTransfer::Srgb);
            }
            (pass, PassTargetKey::new(format))
        };
        drop(renderer);
        Ok(Self {
            surface,
            shared,
            config,
            target,
            pass,
            last: None,
            configured: false,
        })
    }

    #[allow(dead_code)]
    pub(crate) fn ensure_liquid_glass_material(&mut self) -> Result<(), JsError> {
        self.shared.check()?;
        let Ok(mut renderer) = self.shared.renderer.try_borrow_mut() else {
            return Ok(());
        };
        let material_target = self
            .pass
            .sdr_surface_format()
            .map(PassTargetKey::new)
            .unwrap_or(self.target);
        if renderer.capabilities().backdrop
            && !renderer.has_material_for_target(fret_wgpu::LIQUID_GLASS_MATERIAL, material_target)
        {
            let _ = fret_wgpu::liquid_glass::register_default_liquid_glass_material(
                &self.shared.device,
                &mut renderer,
                material_target,
            );
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub(crate) fn sync_textures<'a>(
        &self,
        textures: impl Iterator<Item = (TextureId, [u32; 2], &'a [u8])>,
    ) -> Result<(), JsError> {
        self.shared.check()?;
        let mut queued = self.shared.queued_textures.borrow_mut();
        let mut pending = self.shared.upload_queue.borrow_mut();
        for (id, size, rgba) in textures {
            if queued.contains(&id) {
                continue;
            }
            let desc = fret_wgpu::upload_srgb_sprite(
                &self.shared.device,
                &self.shared.queue,
                None,
                size,
                &[rgba],
                TextureSamplerDesc::LINEAR,
            )
            .map_err(error)?;
            queued.insert(id);
            pending.push_back((id, desc));
        }
        let should_spawn = !self.shared.upload_task_active.get() && !pending.is_empty();
        drop(pending);
        drop(queued);
        if should_spawn {
            self.shared.upload_task_active.set(true);
            let shared = Rc::clone(&self.shared);
            wasm_bindgen_futures::spawn_local(drain_texture_uploads(shared));
        }
        Ok(())
    }

    pub(crate) fn present_frame(
        &mut self,
        ui: PresentableFrame<'_>,
    ) -> Result<Option<DrawStats>, JsError> {
        use wgpu::CurrentSurfaceTexture::*;
        self.shared.check()?;
        let textures_gen = self.shared.textures_generation.get();
        let current = (ui.source, ui.size, ui.painted, textures_gen);
        // The player polls on requestAnimationFrame even when layout and paint are idle.
        if !gpu_needs_frame(
            ui.painted,
            self.last == Some(current),
            self.pass.has_deferred_glyphs(),
        ) {
            return Ok(None);
        }
        if self.shared.upload_task_active.get() || !self.shared.upload_queue.borrow().is_empty() {
            return Ok(None);
        }
        if self.shared.renderer.try_borrow_mut().is_err() {
            return Ok(None);
        }
        let [width, height] = ui.size.pixels;
        if !self.configured || [self.config.width, self.config.height] != [width, height] {
            self.config.width = width;
            self.config.height = height;
            self.surface.configure(&self.shared.device, &self.config);
            self.configured = true;
        }
        self.pass.set_sdr_surface_extent([width, height]);
        let (frame, suboptimal) = match self.surface.get_current_texture() {
            Success(frame) => (frame, false),
            Suboptimal(frame) => (frame, true),
            Lost => return Err(error("WebGPU canvas surface lost")),
            Validation => return Err(error("WebGPU canvas configuration rejected")),
            _ => {
                self.invalidate();
                return Ok(None);
            }
        };
        let Ok(mut renderer) = self.shared.renderer.try_borrow_mut() else {
            return Ok(None);
        };
        let stats = renderer
            .prepare_with_resolver(
                &mut self.pass,
                &self.shared.queue,
                ui.list,
                self.target,
                ui.size.surface(),
                ui.text,
            )
            .map_err(error)?;
        let mut encoder = self
            .shared
            .device
            .create_command_encoder(&Default::default());
        renderer
            .prepare_layers(
                &mut self.pass,
                &mut encoder,
                [width, height],
                BackdropSource::Clear(wgpu::Color::TRANSPARENT),
            )
            .map_err(error)?;
        if self.pass.sdr_surface_format().is_some() {
            renderer
                .render_screen_to_texture_with_slots(
                    &self.pass,
                    &mut encoder,
                    &frame.texture,
                    wgpu::Color::TRANSPARENT,
                    |_, _| {},
                )
                .map_err(error)?;
        } else {
            let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
                format: Some(self.target.color_format()),
                ..Default::default()
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            renderer
                .render_screen(
                    &self.pass,
                    &mut UiRenderPass::new(&mut pass, [width, height]),
                )
                .map_err(error)?;
        }
        self.shared.queue.submit([encoder.finish()]);
        self.shared.queue.present(frame);
        drop(renderer);
        if suboptimal {
            self.invalidate();
        } else {
            self.last = Some(current);
        }
        Ok(Some(DrawStats {
            draw_calls: stats.draw_calls,
            pso_switches: Some(stats.batch_breaks.count(BatchBreakReason::PipelineKind)),
        }))
    }
}

// Single-flight browser task: `present_frame` and `ensure_liquid_glass_material`
// use non-panicking `try_borrow_mut()` while async WebGPU error-scope validation
// completes on this `WgpuUiRenderer`.
#[allow(dead_code, clippy::await_holding_refcell_ref)]
async fn drain_texture_uploads(shared: Rc<SharedGpuState>) {
    loop {
        let next = shared.upload_queue.borrow_mut().pop_front();
        let Some((id, desc)) = next else {
            shared.upload_task_active.set(false);
            break;
        };
        let registered = {
            let Ok(mut renderer) = shared.renderer.try_borrow_mut() else {
                shared.upload_queue.borrow_mut().push_front((id, desc));
                shared.upload_task_active.set(false);
                break;
            };
            renderer.register_external_texture_async(id, desc).await
        };
        if registered.is_ok() {
            shared
                .textures_generation
                .set(shared.textures_generation.get().wrapping_add(1));
        } else {
            shared.queued_textures.borrow_mut().remove(&id);
        }
    }
}

fn transparent_alpha_mode(supported: &[wgpu::CompositeAlphaMode]) -> wgpu::CompositeAlphaMode {
    use wgpu::CompositeAlphaMode as Alpha;
    [Alpha::PreMultiplied, Alpha::PostMultiplied, Alpha::Opaque]
        .into_iter()
        .find(|mode| supported.contains(mode))
        .unwrap_or(Alpha::Auto)
}

fn presentation_alpha(mode: wgpu::CompositeAlphaMode) -> SdrPresentationAlpha {
    if mode == wgpu::CompositeAlphaMode::PreMultiplied {
        SdrPresentationAlpha::Premultiplied
    } else {
        SdrPresentationAlpha::Opaque
    }
}

fn supports_linear_sdr_presentation(srgb_view: bool, rgba16float: bool) -> bool {
    srgb_view || rgba16float
}

fn gpu_needs_frame(paint: u64, unchanged: bool, deferred: bool) -> bool {
    paint != 0 && (!unchanged || deferred)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparent_canvas_prefers_linear_sdr_presentation_when_supported() {
        assert_eq!(
            presentation_alpha(wgpu::CompositeAlphaMode::PreMultiplied),
            SdrPresentationAlpha::Premultiplied
        );
        assert_eq!(
            presentation_alpha(wgpu::CompositeAlphaMode::Opaque),
            SdrPresentationAlpha::Opaque
        );
        assert!(supports_linear_sdr_presentation(false, true));
        assert!(supports_linear_sdr_presentation(true, false));
        assert!(!supports_linear_sdr_presentation(false, false));
    }

    #[test]
    fn webgpu_prefers_canvas_alpha_over_the_default_opaque_mode() {
        use wgpu::CompositeAlphaMode as Alpha;
        assert_eq!(
            transparent_alpha_mode(&[Alpha::Opaque, Alpha::PostMultiplied, Alpha::PreMultiplied]),
            Alpha::PreMultiplied
        );
        assert_eq!(
            transparent_alpha_mode(&[Alpha::Opaque, Alpha::PostMultiplied]),
            Alpha::PostMultiplied
        );
        assert_eq!(transparent_alpha_mode(&[Alpha::Opaque]), Alpha::Opaque);
    }

    #[test]
    fn gpu_retries_static_paint_until_glyph_preparation_settles() {
        assert!(!gpu_needs_frame(0, false, false));
        assert!(gpu_needs_frame(1, false, false));
        assert!(gpu_needs_frame(1, true, true));
        assert!(!gpu_needs_frame(1, true, false));
    }
}
