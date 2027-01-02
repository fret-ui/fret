use fret_render::{AlphaMode, ColorTransfer, UiSurface};
use fret_wgpu::{
    BackdropSource, ExternalTextureDesc, FrameStats, PassTargetKey, TextureSamplerDesc,
    UiPassState, UiRenderPass, WgpuUiRenderer,
};

use super::{ART, FOREGROUND, Result, SILHOUETTE, Tracker, pond::SIDE};

pub const CAPTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const EXTENT: wgpu::Extent3d = wgpu::Extent3d {
    width: SIDE as u32,
    height: SIDE as u32,
    depth_or_array_layers: 1,
};

pub struct PondTextures {
    art: wgpu::Texture,
    foreground: wgpu::Texture,
    silhouette: wgpu::Texture,
}

impl PondTextures {
    pub fn register(device: &wgpu::Device, renderer: &mut WgpuUiRenderer) -> Result<Self> {
        let art = create_texture(device, "water_tracker.art");
        let silhouette = create_texture(device, "water_tracker.silhouette");
        let foreground = create_texture(device, "water_tracker.foreground");
        let nearest = TextureSamplerDesc::LINEAR.with(|sampler| {
            sampler.min_filter = wgpu::FilterMode::Nearest;
            sampler.mag_filter = wgpu::FilterMode::Nearest;
        });
        for (id, texture) in [
            (ART, &art),
            (FOREGROUND, &foreground),
            (SILHOUETTE, &silhouette),
        ] {
            // The sRGB view decodes RGB in hardware. The mask's alpha remains binary.
            renderer.register_external_texture(
                id,
                ExternalTextureDesc::from_texture(
                    texture.clone(),
                    ColorTransfer::Linear,
                    AlphaMode::Straight,
                    nearest,
                ),
            )?;
        }
        Ok(Self {
            art,
            foreground,
            silhouette,
        })
    }

    pub fn upload(&self, queue: &wgpu::Queue, renderer: &mut WgpuUiRenderer, pond: &super::Pond) {
        for (id, texture, pixels) in [
            (ART, &self.art, pond.pixels.as_ref()),
            (FOREGROUND, &self.foreground, pond.foreground.as_ref()),
            (SILHOUETTE, &self.silhouette, pond.silhouette.as_ref()),
        ] {
            queue.write_texture(
                texture.as_image_copy(),
                pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(EXTENT.width * 4),
                    rows_per_image: None,
                },
                EXTENT,
            );
            renderer.mark_texture_updated(id);
        }
    }
}

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    renderer: WgpuUiRenderer,
    pass: UiPassState,
    target: PassTargetKey,
    textures: PondTextures,
}

impl Gpu {
    pub fn new(adapter: &wgpu::Adapter, format: wgpu::TextureFormat) -> Result<Self> {
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("water_tracker.device"),
                ..Default::default()
            }))?;
        let mut renderer = WgpuUiRenderer::new(&device, adapter)?;
        let textures = PondTextures::register(&device, &mut renderer)?;
        let mut pass = renderer.create_pass_state();
        if !format.has_srgb_suffix() {
            pass.set_target_encoding(ColorTransfer::Srgb);
        }
        pass.set_glyph_display_transfer(ColorTransfer::Srgb);
        Ok(Self {
            device,
            queue,
            renderer,
            pass,
            target: PassTargetKey::new(format),
            textures,
        })
    }

    pub fn draw(
        &mut self,
        tracker: &Tracker,
        view: &wgpu::TextureView,
        surface: UiSurface,
    ) -> Result<FrameStats> {
        self.textures
            .upload(&self.queue, &mut self.renderer, &tracker.pond);
        self.renderer.prepare_with_resolver(
            &mut self.pass,
            &self.queue,
            &tracker.list,
            self.target,
            surface,
            &tracker.text,
        )?;

        let size = [view.texture().width(), view.texture().height()];
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("water_tracker.frame"),
            });
        self.renderer.prepare_layers(
            &mut self.pass,
            &mut encoder,
            size,
            BackdropSource::Clear(wgpu::Color::BLACK),
        )?;
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("water_tracker.paint"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.renderer
                .render_screen(&self.pass, &mut UiRenderPass::new(&mut pass, size))?;
        }
        self.queue.submit([encoder.finish()]);
        Ok(self.pass.last_stats())
    }
}

fn create_texture(device: &wgpu::Device, label: &'static str) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: EXTENT,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: CAPTURE_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}
