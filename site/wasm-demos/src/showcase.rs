#![forbid(unsafe_code)]
//! The retained app outlives each canvas, including failed WebGPU attempts.
use fret_core::InputEvent;
use fret_cpu::{
    CpuPixelFormat, CpuSampler, CpuTarget, CpuTexture, CpuTextureFilter, CpuUiRenderer,
};
use fret_render::{AlphaMode, ColorTransfer, DamageRegion, DrawListCacheKey, UiSurface};
use fret_wgpu::{
    BackdropSource, ExternalTextureDesc, PassTargetKey, TextureSamplerDesc, UiPassState,
    UiRenderPass, WgpuUiRenderer,
};
use std::time::Duration;
use wasm_bindgen::{Clamped, JsCast, prelude::*};
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ImageData};

use super::{App, SIZE};
#[allow(dead_code)]
#[path = "game_input.rs"]
mod game_input;
#[path = "gpu_canvas.rs"]
mod gpu_canvas;
use gpu_canvas::GpuCanvas;
pub(super) use gpu_canvas::error;

fn surface(scale_factor: f32) -> UiSurface {
    UiSurface::ScreenOverlay {
        width: SIZE[0] as f32,
        height: SIZE[1] as f32,
        scale_factor,
    }
}

#[wasm_bindgen]
pub struct Demo(pub(super) App);

#[wasm_bindgen]
impl Demo {
    #[wasm_bindgen(constructor)]
    pub fn new(font: &[u8], reduced: bool) -> Result<Demo, JsError> {
        App::new(font, reduced).map(Self).map_err(error)
    }
    pub fn command(&mut self, action: &str) -> Result<(), JsError> {
        self.0.command(action).map_err(error)
    }
    pub fn tick(&mut self, dt: f32, scale: f32) -> Result<bool, JsError> {
        let elapsed = Duration::from_secs_f32(if dt.is_finite() {
            dt.clamp(0.0, 1.0)
        } else {
            0.0
        });
        let step = elapsed.min(Duration::from_secs_f32(0.05));
        self.0.tick(surface(scale), step, elapsed).map_err(error)
    }
    pub fn pointer(
        &mut self,
        phase: &str,
        kind: &str,
        id: u32,
        button: i16,
        xy: &[f32],
        delta: &[f32],
    ) -> Result<bool, JsError> {
        let Some(event) = game_input::pointer(phase, kind, id, button, xy, delta) else {
            return Ok(false);
        };
        self.0.dispatch(event).map_err(error)
    }
    pub fn keyboard(
        &mut self,
        key: &str,
        code: &str,
        modifiers: u8,
        down: bool,
        repeat: bool,
    ) -> Result<bool, JsError> {
        self.0
            .dispatch(game_input::keyboard(key, code, modifiers, down, repeat))
            .map_err(error)
    }
    pub fn focus(&mut self, focused: bool) -> Result<(), JsError> {
        self.0
            .dispatch(InputEvent::WindowFocus(focused))
            .map(|_| ())
            .map_err(error)
    }
}

#[wasm_bindgen]
pub struct Cpu {
    context: CanvasRenderingContext2d,
    renderer: CpuUiRenderer,
    pixels: Vec<u8>,
    last: Option<DrawListCacheKey>,
}
#[wasm_bindgen]
impl Cpu {
    #[wasm_bindgen(constructor)]
    pub fn new(canvas: HtmlCanvasElement) -> Result<Cpu, JsError> {
        let [width, height] = SIZE;
        canvas.set_width(width);
        canvas.set_height(height);
        let context = canvas
            .get_context("2d")
            .map_err(|e| error(format!("{e:?}")))?
            .and_then(|c| c.dyn_into().ok())
            .ok_or_else(|| error("Canvas2D unavailable"))?;
        Ok(Self {
            context,
            renderer: CpuUiRenderer::default(),
            pixels: vec![0; (width * height * 4) as usize],
            last: None,
        })
    }
    pub fn invalidate(&mut self) {
        self.last = None;
    }

    pub fn present(&mut self, demo: &Demo) -> Result<bool, JsError> {
        let (list, text) = demo.0.paint();
        let textures = demo.0.textures();
        if textures.is_empty() && self.last == Some(list.cache_key()) {
            return Ok(true);
        }
        let damage = if self.last.is_some() {
            demo.0.damage()
        } else {
            DamageRegion::FULL
        };
        if damage == DamageRegion::EMPTY {
            self.last = Some(list.cache_key());
            return Ok(true);
        }
        for (id, side, rgba) in textures {
            let texture = CpuTexture::from_rgba8(side, side, rgba)
                .map_err(error)?
                .with_sampler(CpuSampler {
                    filter: CpuTextureFilter::Nearest,
                    ..Default::default()
                });
            self.renderer.register_texture(id, texture);
        }
        let [width, height] = SIZE;
        self.renderer
            .render(
                list,
                CpuTarget {
                    pixels: &mut self.pixels,
                    width,
                    height,
                    stride: width as usize * 4,
                    format: CpuPixelFormat::Rgba8Srgb,
                    scale_factor: 1.0,
                },
                damage,
                text,
            )
            .map_err(error)?;
        let image =
            ImageData::new_with_u8_clamped_array_and_sh(Clamped(&self.pixels), width, height)
                .map_err(|e| error(format!("{e:?}")))?;
        self.context
            .put_image_data(&image, 0.0, 0.0)
            .map_err(|e| error(format!("{e:?}")))?;
        self.last = Some(list.cache_key());
        Ok(true)
    }
}

#[wasm_bindgen]
pub struct Gpu {
    output: GpuCanvas,
    renderer: WgpuUiRenderer,
    pass: UiPassState,
    textures: Vec<wgpu::Texture>,
    scale: f32,
    last: Option<DrawListCacheKey>,
}
#[wasm_bindgen]
impl Gpu {
    pub async fn create(
        canvas: HtmlCanvasElement,
        scale: f32,
        on_invalidate: Option<js_sys::Function>,
    ) -> Result<Gpu, JsError> {
        let output =
            GpuCanvas::create_with_wake(canvas, game_input::pixels(SIZE, scale), on_invalidate)
                .await?;
        let mut renderer = WgpuUiRenderer::new(&output.device, &output.adapter).map_err(error)?;
        let mut textures = Vec::new();
        for &(id, side) in App::TEXTURES {
            let texture = output.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("pond"),
                size: wgpu::Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            // The default external sampler uses nearest minification and magnification.
            renderer
                .register_external_texture_async(
                    id,
                    ExternalTextureDesc::from_texture(
                        texture.clone(),
                        ColorTransfer::Linear,
                        AlphaMode::Straight,
                        TextureSamplerDesc::default(),
                    ),
                )
                .await
                .map_err(error)?;
            textures.push(texture);
        }
        let mut pass = renderer.create_pass_state();
        if !output.format.is_srgb() {
            pass.set_target_encoding(ColorTransfer::Srgb);
        }
        pass.set_glyph_display_transfer(ColorTransfer::Srgb);
        Ok(Self {
            output,
            renderer,
            pass,
            textures,
            scale,
            last: None,
        })
    }
    pub fn invalidate(&mut self) {
        self.last = None;
    }

    pub fn present(&mut self, demo: &Demo) -> Result<bool, JsError> {
        let Self {
            output,
            renderer,
            pass,
            textures,
            scale,
            last,
        } = self;
        let (list, text) = demo.0.paint();
        output.check()?;
        if textures.is_empty() && *last == Some(list.cache_key()) && !pass.has_deferred_glyphs() {
            return Ok(true);
        }
        for ((id, side, rgba), texture) in demo.0.textures().into_iter().zip(textures) {
            output.queue.write_texture(
                texture.as_image_copy(),
                rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(side * 4),
                    rows_per_image: None,
                },
                texture.size(),
            );
            renderer.mark_texture_updated(id);
        }
        let drawn = output.frame(|view| {
            let size = game_input::pixels(SIZE, *scale);
            renderer
                .prepare_with_resolver(
                    pass,
                    &output.queue,
                    list,
                    PassTargetKey::new(output.format),
                    surface(*scale),
                    text,
                )
                .map_err(error)?;
            let mut encoder = output.device.create_command_encoder(&Default::default());
            renderer
                .prepare_layers(
                    pass,
                    &mut encoder,
                    size,
                    BackdropSource::Clear(wgpu::Color::BLACK),
                )
                .map_err(error)?;
            {
                let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                renderer
                    .render_screen(pass, &mut UiRenderPass::new(&mut render, size))
                    .map_err(error)?;
            }
            output.queue.submit([encoder.finish()]);
            Ok(())
        })?;
        if drawn {
            *last = Some(list.cache_key());
        }
        Ok(drawn && !pass.has_deferred_glyphs())
    }
}
