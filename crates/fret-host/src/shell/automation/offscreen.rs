#[cfg(feature = "backend-wgpu")]
use fret_core::text::TextLayoutCache;
use fret_cpu::{CpuPixelFormat, CpuTarget};
use fret_render::DamageRegion;
#[cfg(feature = "backend-wgpu")]
use fret_render::{Color, DrawList, UiSurface};
#[cfg(feature = "backend-wgpu")]
use fret_wgpu::{BackdropSource, PassTargetKey, Rgba8Readback};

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
            return render_gpu(gpu, list, fonts, clear, size, scale);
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
        cpu.renderer
            .render(
                list,
                CpuTarget {
                    pixels: &mut pixels,
                    width,
                    height,
                    stride,
                    format: CpuPixelFormat::Rgba8Srgb,
                    scale_factor: scale,
                },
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
        let renderer = &mut gpu.renderer;
        let mut pass = renderer.create_pass_state();
        let stats = renderer
            .prepare_with_resolver(
                &mut pass,
                &gpu.queue,
                list,
                PassTargetKey::new(FORMAT),
                surface,
                fonts,
            )
            .map_err(|_| Error::Frame)?;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fret.host.automation_capture_target"),
            size: readback.extent(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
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
        Ok((pixels, stats.atlas_uploads))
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
