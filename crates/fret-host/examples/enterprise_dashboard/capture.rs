use super::Result;
#[cfg(any(test, feature = "backend-wgpu"))]
use super::{Dashboard, SIZE};
#[cfg(any(test, feature = "backend-wgpu"))]
use fret_core::{
    InputEvent, NodeId, PointerButton, PointerId, input::PointerPhase, layout::ViewportMetrics,
    text::TextLayoutCache,
};
#[cfg(any(test, feature = "backend-wgpu"))]
use fret_data::frame::SurfaceFrameInput;
#[cfg(any(test, feature = "backend-wgpu"))]
use fret_host::{ClipboardService, HostWindowId, SurfaceId, session::HostedSurface};
#[cfg(feature = "backend-wgpu")]
use fret_render::ColorTransfer;
#[cfg(any(test, feature = "backend-wgpu"))]
use fret_render::UiSurface;
#[cfg(feature = "backend-wgpu")]
use fret_wgpu::{
    BackdropSource, PassTargetKey, Rgba8Readback, UiPassState, UiRenderPass, WgpuUiRenderer,
};
use std::path::Path;
#[cfg(any(test, feature = "backend-wgpu"))]
use std::time::{Duration, Instant};
#[cfg(feature = "backend-wgpu")]
use std::{fs, io::BufWriter};

#[cfg(any(test, feature = "backend-wgpu"))]
const SURFACE: UiSurface = UiSurface::Offscreen {
    width: SIZE[0] as f32,
    height: SIZE[1] as f32,
    scale_factor: 1.,
};
#[cfg(feature = "backend-wgpu")]
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

#[cfg(any(test, feature = "backend-wgpu"))]
pub(super) struct Scene {
    pub app: Dashboard,
    pub ui: HostedSurface,
    text: TextLayoutCache,
    clipboard: ClipboardService,
    epoch: u64,
    origin: Instant,
}

#[cfg(any(test, feature = "backend-wgpu"))]
impl Scene {
    pub fn new() -> Result<Self> {
        let (app, ui, text) = Dashboard::new()?;
        let mut scene = Self {
            app,
            ui,
            text,
            clipboard: ClipboardService::default(),
            epoch: 0,
            origin: Instant::now(),
        };
        scene.settle()?;
        Ok(scene)
    }

    pub fn frame(&mut self) -> Result<()> {
        self.epoch += 1;
        self.ui.tree.admit_anim_frame_requests(self.ui.root);
        let input = SurfaceFrameInput::new(
            self.ui.root,
            ViewportMetrics::new(SURFACE.logical_size().into()),
            1.,
            1. / 60.,
        )
        .for_surface(SURFACE)
        .with_frame_epoch(self.epoch);
        self.ui.step_with_app_at(
            SurfaceId::ROOT,
            input,
            self.origin + Duration::from_secs_f64(self.epoch as f64 / 60.),
            &mut self.text,
            &mut self.app,
        )?;
        Ok(())
    }

    pub fn settle(&mut self) -> Result<()> {
        for _ in 0..16 {
            self.frame()?;
        }
        Ok(())
    }

    pub fn node(&self, key: &str) -> Result<NodeId> {
        self.ui
            .tree
            .find_by_key(self.ui.root, key)
            .ok_or_else(|| format!("missing node {key}").into())
    }

    pub fn event(&mut self, event: InputEvent) -> Result<()> {
        let mut response = self.ui.controls.dispatch(
            &mut self.ui.tree,
            &mut self.ui.store,
            self.ui.root,
            event.clone(),
            Default::default(),
        );
        self.ui.settle_input_with_app(
            &mut self.app,
            &mut self.clipboard,
            (HostWindowId::PRIMARY, SurfaceId::ROOT),
            Some(&event),
            &mut response,
            &mut self.text,
        );
        self.frame()
    }

    pub fn click(&mut self, key: &str) -> Result<()> {
        self.click_node(self.node(key)?)
    }

    pub fn click_node(&mut self, node: NodeId) -> Result<()> {
        let rect = self.ui.tree.visual_bounds(node).ok_or("missing layout")?;
        let pos = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            self.event(phase.at(PointerId::Mouse, pos))?;
        }
        self.settle()
    }

    #[cfg(feature = "backend-wgpu")]
    fn render(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut WgpuUiRenderer,
        pass: &mut UiPassState,
        path: &Path,
    ) -> Result<()> {
        let list = self.ui.draw_list();
        if !list.is_balanced()
            || list.glyphs().is_empty()
            || list.glyphs().iter().any(|g| g.key.glyph_id == 0)
        {
            return Err("unbalanced draw list or missing glyphs".into());
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("workspace"),
            size: wgpu::Extent3d {
                width: SIZE[0],
                height: SIZE[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&Default::default());
        renderer.prepare_with_resolver(
            pass,
            queue,
            list,
            PassTargetKey::new(FORMAT),
            SURFACE,
            &self.text,
        )?;
        if pass.has_deferred_glyphs() {
            return Err("capture has deferred glyphs".into());
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.prepare_layers(
            pass,
            &mut encoder,
            SIZE,
            BackdropSource::Clear(wgpu::Color::WHITE),
        )?;
        {
            let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            renderer.render_screen(pass, &mut UiRenderPass::new(&mut render, SIZE))?;
        }
        let pixels =
            Rgba8Readback::new(SIZE, &device.limits())?.read(device, queue, encoder, &texture)?;
        let mut png = png::Encoder::new(BufWriter::new(fs::File::create(path)?), SIZE[0], SIZE[1]);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()?.write_image_data(&pixels)?;
        Ok(())
    }
}

#[cfg(feature = "backend-wgpu")]
pub fn capture(directory: &Path) -> Result<()> {
    let adapter = pollster::block_on(wgpu::Instance::default().request_adapter(
        &wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        },
    ))?;
    let info = adapter.get_info();
    println!("Capturing on {} ({:?})", info.name, info.backend);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let mut renderer = WgpuUiRenderer::new(&device, &adapter)?;
    // There is no subsequent presentation to finish a cold atlas upload.
    renderer.set_max_new_glyphs_per_frame(std::num::NonZeroU32::MAX);
    let mut pass = renderer.create_pass_state();
    pass.set_glyph_display_transfer(ColorTransfer::Srgb);
    let mut scene = Scene::new()?;
    fs::create_dir_all(directory)?;
    let mut save = |scene: &Scene, name: &str| {
        scene.render(
            &device,
            &queue,
            &mut renderer,
            &mut pass,
            &directory.join(name),
        )
    };
    save(&scene, "enterprise-dark.png")?;
    scene.click("command_palette_trigger")?;
    save(&scene, "enterprise-command-palette.png")?;
    scene.event(InputEvent::TextCommit("edit".into()))?;
    scene.settle()?;
    save(&scene, "enterprise-command-palette-search.png")?;
    for _ in 0..4 {
        scene.event(InputEvent::KeyDown {
            stroke: fret_core::KeyStroke::logical(
                fret_core::KeyCode::Backspace,
                Default::default(),
            ),
            repeat: false,
        })?;
    }
    scene.settle()?;
    scene.event(InputEvent::TextCommit("theme".into()))?;
    scene.settle()?;
    scene.event(InputEvent::KeyDown {
        stroke: fret_core::KeyStroke::logical(fret_core::KeyCode::Enter, Default::default()),
        repeat: false,
    })?;
    scene.settle()?;
    save(&scene, "enterprise-command-palette-subpage.png")?;
    scene.event(InputEvent::KeyDown {
        stroke: fret_core::KeyStroke::logical(fret_core::KeyCode::Escape, Default::default()),
        repeat: false,
    })?;
    scene.settle()?;
    scene.event(InputEvent::KeyDown {
        stroke: fret_core::KeyStroke::logical(fret_core::KeyCode::Escape, Default::default()),
        repeat: false,
    })?;
    scene.settle()?;
    scene.click("theme")?;
    if super::get(&scene.ui.store, "view.palette").as_i64() != Some(1) {
        return Err("expected light theme".into());
    }
    save(&scene, "enterprise-light.png")?;
    scene.click("theme")?;
    scene.click("theme")?;
    scene.click("Settings")?;
    scene.click("notifications")?;
    scene.click("back")?;
    if !scene.app.routes.view().pending() || scene.app.prompt.is_none() {
        return Err("expected the unsaved changes prompt".into());
    }
    save(&scene, "enterprise-settings-guard.png")
}

#[cfg(not(feature = "backend-wgpu"))]
pub fn capture(_directory: &Path) -> Result<()> {
    Err("--capture requires the backend-wgpu feature".into())
}
