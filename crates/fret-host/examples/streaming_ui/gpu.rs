use fret_render::{ColorTransfer, UiSurface};
use fret_wgpu::{
    BackdropSource, FrameStats, PassTargetKey, UiPassState, UiRenderPass, WgpuUiRenderer,
};

use super::{Result, capture::Scene};

pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    renderer: WgpuUiRenderer,
    pass: UiPassState,
}

impl Gpu {
    pub fn new(adapter: &wgpu::Adapter) -> Result<Self> {
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("streaming_ui.device"),
                ..Default::default()
            }))?;
        let renderer = WgpuUiRenderer::new(&device, adapter)?;
        let mut pass = renderer.create_pass_state();
        pass.set_glyph_display_transfer(ColorTransfer::Srgb);
        Ok(Self {
            device,
            queue,
            renderer,
            pass,
        })
    }

    pub fn draw(
        &mut self,
        scene: &Scene,
        view: &wgpu::TextureView,
        surface: UiSurface,
    ) -> Result<FrameStats> {
        self.renderer.prepare_with_resolver(
            &mut self.pass,
            &self.queue,
            scene.ui.draw_list(),
            PassTargetKey::new(FORMAT),
            surface,
            &scene.text,
        )?;
        let size = [view.texture().width(), view.texture().height()];
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("streaming_ui.frame"),
            });
        self.renderer.prepare_layers(
            &mut self.pass,
            &mut encoder,
            size,
            BackdropSource::Clear(wgpu::Color::WHITE),
        )?;
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("streaming_ui.paint"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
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
