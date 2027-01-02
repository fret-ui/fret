#[cfg(feature = "backend-wgpu")]
use fret_core::text::TextLayoutCache;
use fret_cpu::{CpuPixelFormat, CpuTarget};
use fret_render::DamageRegion;
#[cfg(feature = "backend-wgpu")]
use fret_render::{Color, DrawList, UiSurface};
#[cfg(feature = "backend-wgpu")]
use fret_wgpu::{BackdropSource, GlyphAtlasPressure, PassTargetKey, Rgba8Readback};

use crate::{HostSession, SurfaceId, surface::SharedCpuContext};

use super::DriverErrorCode as Error;

#[derive(Debug, Default)]
pub(super) struct OffscreenRenderer {
    // Retain software caches for headless capture without changing the session's backend.
    cpu: Option<(u64, SharedCpuContext)>,
}

impl OffscreenRenderer {
    /// Replays the selected surface's extracted list at its logical origin. `size` is
    /// in physical pixels and `scale` is the list's pixels per logical pixel.
    /// Pixels are tightly packed straight-alpha sRGB RGBA. The count covers public
    /// atlas texture uploads issued by this render.
    ///
    /// Capture samples retained texture uploads and resources registered on the
    /// active renderer. GPU materials require a pipeline for the capture target.
    /// Capture skips host compositor callbacks and native window chrome. Software
    /// capture can sample CPU textures and replay commands supported by the CPU renderer.
    pub(super) fn render(
        &mut self,
        session: &mut HostSession,
        surface: SurfaceId,
        size: [u32; 2],
        scale: f32,
    ) -> Result<(Vec<u8>, u32), Error> {
        let (ui, _) = session
            .surfaces
            .get(&surface)
            .ok_or(Error::MissingSurface)?;
        let list = ui.draw_list();
        let fonts = &session.text;
        let clear = session.config.clear_color;
        #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
        let clear = session
            .window_for_surface(surface)
            .and_then(|id| session.windows.get(&id))
            .map_or(clear, |window| window.options.clear_color);
        let uploads = &session.rendering.uploads;
        #[cfg(feature = "backend-wgpu")]
        if let Some(gpu) = &mut session.rendering.gpu {
            self.cpu = None;
            if gpu.errors.is_lost() {
                return Err(Error::Frame);
            }
            gpu.sync_uploads(uploads).map_err(|_| Error::Frame)?;
            return render_gpu(gpu, list, fonts, clear, size, scale, &session.config);
        }

        let [width, height] = size;
        let stride = (width as usize)
            .checked_mul(4)
            .ok_or(Error::LimitExceeded)?;
        let length = stride
            .checked_mul(height as usize)
            .ok_or(Error::LimitExceeded)?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(length)
            .map_err(|_| Error::LimitExceeded)?;
        pixels.resize(length, 0);
        let namespace = fonts.font_namespace();
        #[cfg(feature = "backend-cpu")]
        let cpu = if let Some(cpu) = &mut session.rendering.cpu {
            self.cpu = None;
            cpu
        } else {
            self.cached_cpu(namespace)
        };
        #[cfg(not(feature = "backend-cpu"))]
        let cpu = self.cached_cpu(namespace);
        cpu.sync_uploads(uploads).map_err(|_| Error::Frame)?;
        cpu.renderer.set_clear_color(clear);
        session.config.apply_cpu_renderer(&mut cpu.renderer);
        cpu.renderer
            .render(
                list,
                CpuTarget::new(
                    &mut pixels,
                    width,
                    height,
                    stride,
                    CpuPixelFormat::Rgba8Srgb,
                    scale,
                ),
                DamageRegion::FULL,
                fonts,
            )
            .map_err(|_| Error::Frame)?;
        Ok((pixels, 0))
    }

    fn cached_cpu(&mut self, namespace: u64) -> &mut SharedCpuContext {
        // Its font namespace distinguishes sessions even when their upload revisions match.
        if self.cpu.as_ref().is_some_and(|(id, _)| *id != namespace) {
            self.cpu = None;
        }
        &mut self
            .cpu
            .get_or_insert_with(|| (namespace, SharedCpuContext::new()))
            .1
    }
}

#[cfg(feature = "backend-wgpu")]
fn render_gpu(
    gpu: &mut crate::SharedGpuContext,
    list: &DrawList,
    fonts: &TextLayoutCache,
    clear: Color,
    size: [u32; 2],
    scale: f32,
    config: &crate::HostConfig,
) -> Result<(Vec<u8>, u32), Error> {
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

    let device = &gpu.device;
    let readback = Rgba8Readback::new(size, &device.limits()).map_err(|_| Error::LimitExceeded)?;
    let surface = UiSurface::Offscreen {
        width: size[0] as f32 / scale,
        height: size[1] as f32 / scale,
        scale_factor: scale,
    };
    let clear = crate::surface::window_clear(clear, FORMAT, false, 1.0);
    let scopes = crate::surface::GpuErrorScopes::new(device);
    let rendered = (|| {
        // A capture must release its atlas leases and device resources before returning.
        const MAX_GLYPH_PREPARE_PASSES: usize = 64;
        let renderer = &mut gpu.renderer;
        let mut pass = renderer.create_pass_state();
        let mut total_uploads = 0u32;
        let mut stalled_passes = 0u8;
        for _ in 0..MAX_GLYPH_PREPARE_PASSES {
            let stats = renderer
                .prepare_with(
                    &mut pass,
                    &gpu.queue,
                    list,
                    PassTargetKey::new(FORMAT),
                    surface,
                    config.apply_wgpu_prepare(fret_wgpu::PrepareConfig::new().with_fonts(fonts)),
                )
                .map_err(|_| Error::Frame)?;
            total_uploads = total_uploads.saturating_add(stats.atlas_uploads);
            if !pass.has_deferred_glyphs() {
                break;
            }
            match pass.glyph_atlas_pressure() {
                GlyphAtlasPressure::WorkQuota => {
                    if stats.atlas_rasterizations == 0
                        && stats.glyph_evictions == 0
                        && stats.reclaimed_tiles == 0
                    {
                        stalled_passes += 1;
                        if stalled_passes >= 2 {
                            return Err(Error::Frame);
                        }
                    } else {
                        stalled_passes = 0;
                    }
                }
                GlyphAtlasPressure::AwaitingSubmit | GlyphAtlasPressure::PinnedByPeer => {
                    return Err(Error::Frame);
                }
                _ => break,
            }
        }
        if pass.has_deferred_glyphs() {
            return Err(Error::Frame);
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fret.host.automation_capture_target"),
            size: readback.extent(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("fret.host.automation_capture_encoder"),
        });
        renderer
            .prepare_layers(&mut pass, &mut encoder, size, BackdropSource::Clear(clear))
            .map_err(|_| Error::Frame)?;
        renderer
            .render_screen_to_texture_with_slots(&pass, &mut encoder, &texture, clear, |_, _| {})
            .map_err(|_| Error::Frame)?;
        let mut pixels = readback
            .read(device, &gpu.queue, encoder, &texture)
            .map_err(|_| Error::Frame)?;
        straighten_alpha(&mut pixels);
        Ok((pixels, total_uploads))
    })();
    if scopes.resolve().is_some() || gpu.errors.is_lost() {
        return Err(Error::Frame);
    }
    rendered
}

#[cfg(feature = "backend-wgpu")]
fn straighten_alpha(pixels: &mut [u8]) {
    fn encode(linear: f32) -> u8 {
        let srgb = if linear <= 0.003_130_8 {
            12.92 * linear
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        };
        (srgb * 255.0).round() as u8
    }

    // The attachment encodes premultiplied linear RGB as sRGB. Divide in linear light.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        match *pixel {
            [_, _, _, 255] => {}
            [_, _, _, 0] => *pixel = [0; 4],
            [r, g, b, alpha] => {
                let Color { r, g, b, a } = Color::from_srgb8(r, g, b, alpha);
                *pixel = [encode(r / a), encode(g / a), encode(b / a), alpha];
            }
        }
    }
}

#[cfg(all(test, feature = "backend-wgpu", not(target_arch = "wasm32")))]
mod tests {
    use std::num::NonZeroU32;
    use std::sync::Arc;

    use fret_core::text::TextLayoutCache;
    use fret_driver::surface::{DeviceErrorState, SharedGpuConfig, SharedGpuContext};
    use fret_render::{Color, DrawList, Icon, IconPath, IconStyle, Rect};

    use super::*;

    fn test_gpu() -> Option<SharedGpuContext> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::all() - wgpu::Backends::NOOP;
        let instance = wgpu::Instance::new(descriptor);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .or_else(|_| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: true,
                ..Default::default()
            }))
        })
        .ok()?;
        let limits = adapter.limits();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("fret.host.offscreen_test"),
            required_features: wgpu::Features::empty(),
            required_limits: limits,
            ..Default::default()
        }))
        .ok()?;
        let errors = Arc::new(DeviceErrorState::default());
        let config = SharedGpuConfig::new(instance, adapter, device, queue, errors);
        SharedGpuContext::from_shared(&config).ok()?
    }

    #[test]
    fn gpu_offscreen_capture_drains_deferred_glyphs_before_readback() {
        let Some(mut gpu) = test_gpu() else {
            return;
        };
        gpu.renderer
            .set_max_new_glyphs_per_frame(NonZeroU32::new(1).unwrap());
        let mut list = DrawList::new();
        for i in 0..4u32 {
            let x = 8.0 + (i as f32) * 20.0;
            let icon = Icon::new([IconPath::new(
                format!("M 2 2 L 14 {} L 2 14 Z", 4 + i * 2),
                IconStyle::Fill,
            )]);
            list.push_icon(&icon, Rect::new(x, 8.0, 16.0, 16.0), Color::WHITE);
        }
        let fonts = TextLayoutCache::new();
        let config = crate::HostConfig::default();
        let (cold_pixels, cold_uploads) = render_gpu(
            &mut gpu,
            &list,
            &fonts,
            Color::BLACK,
            [96, 32],
            1.0,
            &config,
        )
        .expect("cold capture must drain deferred glyphs");
        assert!(
            cold_uploads >= 4,
            "expected at least 4 incremental atlas uploads under 1-glyph/pass budget, got {cold_uploads}"
        );
        let (warm_pixels, warm_uploads) = render_gpu(
            &mut gpu,
            &list,
            &fonts,
            Color::BLACK,
            [96, 32],
            1.0,
            &config,
        )
        .expect("warm capture");
        assert_eq!(warm_uploads, 0);
        assert_eq!(
            cold_pixels, warm_pixels,
            "cold capture with deferred glyphs must match warmed capture byte-for-byte"
        );
    }

    #[test]
    fn gpu_offscreen_capture_respects_host_config_crisp_edges() {
        let Some(mut gpu) = test_gpu() else {
            return;
        };
        let mut list = DrawList::new();
        let mut paint = fret_render::QuadPaint::default();
        paint.corners = fret_render::Corners::all(12.0);
        list.push_quad(
            Rect::new(8.0, 8.0, 48.0, 48.0),
            Color::WHITE,
            fret_render::BorderWidths::default(),
            1.0,
            paint,
        );
        let fonts = TextLayoutCache::new();
        let smooth_cfg = crate::HostConfig::default();
        let crisp_cfg = crate::HostConfig::default().with_pixel_canvas([64, 64]);

        let (smooth, _) = render_gpu(
            &mut gpu,
            &list,
            &fonts,
            Color::TRANSPARENT,
            [64, 64],
            1.0,
            &smooth_cfg,
        )
        .expect("smooth offscreen capture");
        let (crisp, _) = render_gpu(
            &mut gpu,
            &list,
            &fonts,
            Color::TRANSPARENT,
            [64, 64],
            1.0,
            &crisp_cfg,
        )
        .expect("crisp offscreen capture");

        let smooth_fringes = smooth
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] > 0 && px[3] < 255)
            .count();
        let crisp_fringes = crisp
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] > 0 && px[3] < 255)
            .count();
        assert!(
            smooth_fringes > 8,
            "default smooth offscreen capture should produce AA fringes"
        );
        assert_eq!(
            crisp_fringes, 0,
            "pixel-canvas HostConfig offscreen capture must disable AA fringes"
        );
    }
}

#[cfg(test)]
mod cpu_tests {
    use fret_core::{NodeKind, NodeStyle, UiTree};
    use fret_render::{BorderWidths, Color, Corners, DrawList, QuadPaint, Rect};

    use crate::session::HostedSurface;
    use crate::{HostConfig, HostSession, SurfaceId};

    use super::OffscreenRenderer;

    #[test]
    fn offscreen_cpu_capture_respects_host_config_crisp_edges() {
        let mut list = DrawList::new();
        let mut paint = QuadPaint::default();
        paint.corners = Corners::all(12.0);
        list.push_quad(
            Rect::new(8.0, 8.0, 48.0, 48.0),
            Color::WHITE,
            BorderWidths::default(),
            1.0,
            paint,
        );

        let render_with = |config: HostConfig| {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, NodeStyle::default());
            let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
            let mut session = HostSession::new(config, ui);
            session.surfaces.get_mut(&SurfaceId::ROOT).unwrap().0.list = list.clone();
            let mut offscreen = OffscreenRenderer::default();
            offscreen
                .render(&mut session, SurfaceId::ROOT, [64, 64], 1.0)
                .expect("offscreen CPU capture")
                .0
        };

        let mut smooth_cfg = HostConfig::new("Smooth", 64, 64);
        smooth_cfg.clear_color = Color::TRANSPARENT;
        let mut crisp_cfg = HostConfig::new("Crisp", 64, 64).with_pixel_canvas([64, 64]);
        crisp_cfg.clear_color = Color::TRANSPARENT;

        let smooth = render_with(smooth_cfg);
        let crisp = render_with(crisp_cfg);
        let smooth_fringes = smooth
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] > 0 && px[3] < 255)
            .count();
        let crisp_fringes = crisp
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] > 0 && px[3] < 255)
            .count();
        assert!(smooth_fringes > 8, "smooth CPU offscreen capture should AA");
        assert_eq!(
            crisp_fringes, 0,
            "crisp CPU offscreen capture must disable AA fringes"
        );
    }
}
