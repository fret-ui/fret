#![forbid(unsafe_code)]

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering::Relaxed},
};

use fret_core::{
    CursorIcon, InputEvent, KeyCode, KeyStroke, Modifiers, PointerButton, PointerId,
    input::PointerPhase, text::TextLayoutCache,
};
use fret_render::{ColorTransfer, DrawList, MaterialId, Rect, UiSurface};
use fret_wgpu::{
    BackdropSource, LiquidGlassMorphBinding, PassTargetKey, SdrPresentationAlpha, UiPassState,
    UiRenderPass, WgpuUiRenderer, register_liquid_glass_material_for_frame,
    register_liquid_glass_morph_material_for_frame,
};
use serde::Serialize;
use wasm_bindgen::prelude::*;
use web_sys::{HtmlCanvasElement, Performance};

#[path = "../canvas_device.rs"]
mod canvas_device;
#[allow(dead_code)]
#[path = "../input.rs"]
mod input;
#[allow(dead_code)]
#[path = "../../../../crates/fret-host/examples/liquid_glass/scene.rs"]
mod scene;

use scene::{
    LIQUID_GLASS_BACKDROP_PADDING, LIQUID_GLASS_BLUR_RADIUS, LiquidGlassScene, OpticalPreset,
    WINDOW_SIZE,
};

const MAX_PHYSICAL_EDGE: u32 = 2560;
const MAX_DPR: f32 = 2.0;

fn error(message: impl std::fmt::Display) -> JsError {
    JsError::new(&message.to_string())
}

fn preset_index(preset: OpticalPreset) -> u8 {
    match preset {
        OpticalPreset::ClearApple => 0,
        OpticalPreset::FrostedPanel => 1,
        OpticalPreset::CrystalLens => 2,
        OpticalPreset::DarkObsidian => 3,
    }
}

fn cursor_css(icon: CursorIcon) -> &'static str {
    match icon {
        CursorIcon::Grab => "grab",
        CursorIcon::Grabbing => "grabbing",
        CursorIcon::Pointer => "pointer",
        _ => "default",
    }
}

fn compute_pixels(width: f32, height: f32, dpr: f32) -> ([f32; 2], [u32; 2], f32) {
    let w = if width.is_finite() {
        width.clamp(320.0, 2560.0)
    } else {
        WINDOW_SIZE[0] as f32
    };
    let h = if height.is_finite() {
        height.clamp(240.0, 1800.0)
    } else {
        WINDOW_SIZE[1] as f32
    };
    let edge = MAX_PHYSICAL_EDGE as f32;
    let raw_dpr = if dpr.is_finite() {
        dpr.clamp(1.0, MAX_DPR)
    } else {
        1.0
    };
    let scale = raw_dpr.min(edge / w.max(h));
    let px = [
        (w * scale).round().clamp(1.0, edge) as u32,
        (h * scale).round().clamp(1.0, edge) as u32,
    ];
    let logical = [px[0] as f32 / scale, px[1] as f32 / scale];
    (logical, px, scale)
}

#[derive(Serialize)]
struct FrameReport {
    presented: bool,
    frame_ms: f64,
    active_springs: bool,
    preset: u8,
    active_tab: usize,
    reduce_transparency: bool,
    increase_contrast: bool,
    reduce_motion: bool,
    morph_fused: bool,
    cursor: &'static str,
}

#[wasm_bindgen]
pub struct BrowserLiquidGlass {
    canvas: HtmlCanvasElement,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    target: PassTargetKey,
    renderer: WgpuUiRenderer,
    pass: UiPassState,
    morph_binding: LiquidGlassMorphBinding,
    scene: LiquidGlassScene,
    text: TextLayoutCache,
    list: DrawList,
    logical_size: [f32; 2],
    pixels: [u32; 2],
    scale: f32,
    needs_paint: bool,
    configured: bool,
    performance: Performance,
    lost: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
}

#[wasm_bindgen]
impl BrowserLiquidGlass {
    pub async fn create(
        canvas: HtmlCanvasElement,
        font: &[u8],
        width: f32,
        height: f32,
        dpr: f32,
        reduced_motion: bool,
    ) -> Result<BrowserLiquidGlass, JsError> {
        let performance = web_sys::window()
            .and_then(|window| window.performance())
            .ok_or_else(|| error("Browser performance clock unavailable"))?;

        let mut text = TextLayoutCache::new();
        if text.register_font_bytes(font) == 0 {
            return Err(error("Could not register Inter font for Liquid Glass demo"));
        }

        let (logical_size, pixels, scale) = compute_pixels(width, height, dpr);
        canvas.set_width(pixels[0]);
        canvas.set_height(pixels[1]);

        let (_instance, surface, adapter, device, queue) =
            canvas_device::create(canvas.clone()).await?;

        let lost = Arc::new(AtomicBool::new(false));
        let lost_signal = Arc::clone(&lost);
        device.set_device_lost_callback(move |_, _| {
            lost_signal.store(true, Relaxed);
        });
        let failed = Arc::new(AtomicBool::new(false));
        let failed_signal = Arc::clone(&failed);
        device.on_uncaptured_error(Arc::new(move |_| {
            failed_signal.store(true, Relaxed);
        }));

        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).map_err(error)?;
        if !renderer.capabilities().backdrop {
            return Err(error(
                "WebGPU adapter does not support backdrop sampling required for Liquid Glass",
            ));
        }

        let capabilities = surface.get_capabilities(&adapter);
        let mut config = surface
            .get_default_config(&adapter, pixels[0], pixels[1])
            .ok_or_else(|| error("No compatible WebGPU canvas format"))?;
        config.usage |= wgpu::TextureUsages::COPY_SRC;
        config.alpha_mode = [
            wgpu::CompositeAlphaMode::Opaque,
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::PostMultiplied,
        ]
        .into_iter()
        .find(|mode| capabilities.alpha_modes.contains(mode))
        .unwrap_or(wgpu::CompositeAlphaMode::Auto);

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

        let alpha = if premultiplied {
            SdrPresentationAlpha::Premultiplied
        } else {
            SdrPresentationAlpha::Opaque
        };
        let can_linear_sdr = srgb_view || renderer.capabilities().rgba16float;
        let (pass, target) = if let Some(pass) = can_linear_sdr
            .then(|| {
                renderer.create_sdr_surface_pass_state_with_alpha(
                    config.format,
                    pixels,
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
            if !format.has_srgb_suffix() {
                pass.set_target_encoding(ColorTransfer::Srgb);
            }
            (pass, PassTargetKey::new(format))
        };

        surface.configure(&device, &config);

        let material_target = pass
            .sdr_surface_format()
            .map(PassTargetKey::new)
            .unwrap_or(target);
        let material_id = register_liquid_glass_material_for_frame(
            &device,
            &mut renderer,
            material_target,
            LIQUID_GLASS_BLUR_RADIUS,
            1.0,
            LIQUID_GLASS_BACKDROP_PADDING,
        );
        if material_id == MaterialId(0) {
            return Err(error("Failed to compile Liquid Glass GPU shader pipeline"));
        }
        let (morph_id, morph_binding) = register_liquid_glass_morph_material_for_frame(
            &device,
            &mut renderer,
            material_target,
            LIQUID_GLASS_BLUR_RADIUS,
            1.0,
            LIQUID_GLASS_BACKDROP_PADDING,
        )
        .ok_or_else(|| error("Failed to compile Liquid Glass Morph GPU shader pipeline"))?;

        if let Some(failure) = validation.pop().await {
            return Err(error(failure));
        }

        let mut scene = LiquidGlassScene::new();
        scene.set_material_id(material_id);
        scene.set_morph_material_id(morph_id);
        scene.set_viewport(Rect::new(0.0, 0.0, logical_size[0], logical_size[1]));
        scene.set_reduce_motion(reduced_motion);
        scene.sync_text(&mut text, scale);
        morph_binding.update(&queue, &scene.active_morph_group());

        Ok(Self {
            canvas,
            surface,
            device,
            queue,
            config,
            target,
            renderer,
            pass,
            morph_binding,
            scene,
            text,
            list: DrawList::new(),
            logical_size,
            pixels,
            scale,
            needs_paint: true,
            configured: true,
            performance,
            lost,
            failed,
        })
    }

    pub fn resize(&mut self, width: f32, height: f32, dpr: f32) -> Result<(), JsError> {
        self.check()?;
        let (logical_size, pixels, scale) = compute_pixels(width, height, dpr);
        if pixels != self.pixels || (scale - self.scale).abs() > 1e-4 {
            let max_dim = self.device.limits().max_texture_dimension_2d;
            if pixels[0].max(pixels[1]) > max_dim {
                return Err(error("Canvas exceeds the WebGPU texture limit"));
            }
            self.canvas.set_width(pixels[0]);
            self.canvas.set_height(pixels[1]);
            self.config.width = pixels[0];
            self.config.height = pixels[1];
            self.surface.configure(&self.device, &self.config);
            self.configured = true;
            self.logical_size = logical_size;
            self.pixels = pixels;
            self.scale = scale;
            self.scene
                .set_viewport(Rect::new(0.0, 0.0, logical_size[0], logical_size[1]));
            self.needs_paint = true;
        }
        Ok(())
    }

    pub fn pointer(
        &mut self,
        phase: &str,
        kind: &str,
        id: u32,
        button: i16,
        xy: &[f32],
        delta: &[f32],
    ) -> bool {
        let Some(event) = input::pointer(phase, kind, id, button, xy, delta) else {
            return false;
        };
        if self.scene.handle_input(&event) {
            self.needs_paint = true;
            true
        } else {
            false
        }
    }

    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, modifiers: u8) -> bool {
        let event =
            PointerPhase::Wheel([dx, dy], input::modifiers(modifiers)).at(PointerId::Mouse, [x, y]);
        if self.scene.handle_input(&event) {
            self.needs_paint = true;
            true
        } else {
            false
        }
    }

    pub fn keyboard(
        &mut self,
        key: &str,
        code: &str,
        modifiers: u8,
        down: bool,
        repeat: bool,
    ) -> bool {
        let event = input::keyboard(key, code, modifiers, down, repeat);
        if self.scene.handle_input(&event) {
            self.needs_paint = true;
            true
        } else {
            false
        }
    }

    pub fn set_preset(&mut self, index: u8) -> bool {
        let ch = match index {
            0 => "1",
            1 => "2",
            2 => "3",
            3 => "4",
            _ => return false,
        };
        let event = InputEvent::KeyDown {
            stroke: KeyStroke {
                key: KeyCode::Character(ch.into()),
                physical_key: None,
                modifiers: Modifiers::default(),
            },
            repeat: false,
        };
        if self.scene.handle_input(&event) {
            self.needs_paint = true;
            true
        } else {
            false
        }
    }

    pub fn set_reduce_transparency(&mut self, enabled: bool) -> bool {
        if self.scene.reduce_transparency == enabled {
            return false;
        }
        self.scene.reduce_transparency = enabled;
        self.needs_paint = true;
        true
    }

    pub fn set_increase_contrast(&mut self, enabled: bool) -> bool {
        if self.scene.increase_contrast == enabled {
            return false;
        }
        self.scene.increase_contrast = enabled;
        self.needs_paint = true;
        true
    }

    pub fn set_reduce_motion(&mut self, enabled: bool) -> bool {
        if self.scene.set_reduce_motion(enabled) {
            self.needs_paint = true;
            true
        } else {
            false
        }
    }

    pub fn select_tab(&mut self, index: u8) -> bool {
        let idx = usize::from(index);
        let layout = self.scene.layout();
        let Some(rect) = layout.tab_rects.get(idx).copied() else {
            return false;
        };
        let event = InputEvent::PointerDown {
            id: PointerId::Mouse,
            point: [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5],
            button: PointerButton::Primary,
        };
        if self.scene.handle_input(&event) {
            self.needs_paint = true;
            true
        } else {
            false
        }
    }

    pub fn reset(&mut self) -> bool {
        let event = InputEvent::KeyDown {
            stroke: KeyStroke {
                key: KeyCode::Character("r".into()),
                physical_key: None,
                modifiers: Modifiers::default(),
            },
            repeat: false,
        };
        if self.scene.handle_input(&event) {
            self.needs_paint = true;
            true
        } else {
            false
        }
    }

    pub fn frame(&mut self, dt_seconds: f32) -> Result<JsValue, JsError> {
        use wgpu::CurrentSurfaceTexture::*;
        self.check()?;
        let start_ms = self.performance.now();

        let spring_moved = self.scene.step_springs(dt_seconds);
        let active_springs = self.scene.has_active_springs();
        let should_draw =
            self.needs_paint || spring_moved || active_springs || self.pass.has_deferred_glyphs();

        let mut presented = false;
        if should_draw {
            if !self.configured {
                self.surface.configure(&self.device, &self.config);
                self.configured = true;
            }
            let bounds = Rect::new(0.0, 0.0, self.logical_size[0], self.logical_size[1]);
            self.scene.set_viewport(bounds);
            self.scene.sync_text(&mut self.text, self.scale);
            self.morph_binding
                .update(&self.queue, &self.scene.active_morph_group());

            self.list.clear();
            self.scene.build_draw_list(bounds, 1.0, &mut self.list);

            self.pass.set_sdr_surface_extent(self.pixels);
            let surface_desc = UiSurface::ScreenOverlay {
                width: self.logical_size[0],
                height: self.logical_size[1],
                scale_factor: self.scale,
            };

            let (frame, suboptimal) = match self.surface.get_current_texture() {
                Success(frame) => (frame, false),
                Suboptimal(frame) => (frame, true),
                Outdated => {
                    self.configured = false;
                    return self.report(false, self.performance.now() - start_ms, active_springs);
                }
                Lost => return Err(error("WebGPU canvas surface lost")),
                Validation => return Err(error("WebGPU canvas configuration rejected")),
                _ => {
                    self.configured = false;
                    return self.report(false, self.performance.now() - start_ms, active_springs);
                }
            };

            self.renderer
                .prepare_with_resolver(
                    &mut self.pass,
                    &self.queue,
                    &self.list,
                    self.target,
                    surface_desc,
                    &self.text,
                )
                .map_err(error)?;

            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.renderer
                .prepare_layers(
                    &mut self.pass,
                    &mut encoder,
                    self.pixels,
                    BackdropSource::Clear(wgpu::Color::BLACK),
                )
                .map_err(error)?;

            if self.pass.sdr_surface_format().is_some() {
                self.renderer
                    .render_screen_to_texture_with_slots(
                        &self.pass,
                        &mut encoder,
                        &frame.texture,
                        wgpu::Color::BLACK,
                        |_, _| {},
                    )
                    .map_err(error)?;
            } else {
                let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(self.target.color_format()),
                    ..Default::default()
                });
                let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                self.renderer
                    .render_screen(&self.pass, &mut UiRenderPass::new(&mut rpass, self.pixels))
                    .map_err(error)?;
            }
            self.queue.submit([encoder.finish()]);
            self.queue.present(frame);
            if suboptimal {
                self.configured = false;
            }
            self.needs_paint = active_springs || self.pass.has_deferred_glyphs();
            presented = true;
        }

        let elapsed = self.performance.now() - start_ms;
        self.report(presented, elapsed, active_springs)
    }

    fn check(&self) -> Result<(), JsError> {
        if self.lost.load(Relaxed) {
            return Err(error("WebGPU device lost"));
        }
        if self.failed.load(Relaxed) {
            return Err(error("WebGPU reported an uncaptured device error"));
        }
        Ok(())
    }

    fn report(
        &self,
        presented: bool,
        frame_ms: f64,
        active_springs: bool,
    ) -> Result<JsValue, JsError> {
        let layout = self.scene.layout();
        serde_wasm_bindgen::to_value(&FrameReport {
            presented,
            frame_ms,
            active_springs,
            preset: preset_index(self.scene.preset),
            active_tab: self.scene.active_tab,
            reduce_transparency: self.scene.reduce_transparency,
            increase_contrast: self.scene.increase_contrast,
            reduce_motion: self.scene.reduce_motion,
            morph_fused: layout.is_morph_fused(),
            cursor: cursor_css(self.scene.cursor_icon()),
        })
        .map_err(error)
    }
}
