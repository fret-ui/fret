mod producer;
#[cfg(test)]
mod tests;

use fret_base::UiSession;
use fret_core::{TextureResolution, layout::ViewportMetrics};
use fret_data::{
    asset::AssetUri,
    frame::SurfaceFrameInput,
    runtime::{FretBundle, MountedBundle},
};
use fret_render::{DrawList, TextureId, UiSurface};
use fret_wgpu::{PassTargetKey, Rgba8Readback, UiRenderPass};
use producer::{Gpu, RGBA};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SIZE: [u32; 2] = [480, 320];

struct Console {
    session: UiSession,
    mount: MountedBundle,
    badge: AssetUri,
    panel: AssetUri,
    previews: [AssetUri; 2],
    banner: AssetUri,
    generation: u64,
    pending: bool,
}

impl Console {
    fn new() -> Result<Self> {
        let bundle = FretBundle::compile_single_module(include_str!("scene.fret"))?;
        let mut session = UiSession::new();
        let mount = session.mount_bundle(&bundle, "Console", Default::default())?;
        // Producer URIs belong to the engine, outside the package asset table.
        let mut bind = |name: &str, uri: &str| -> Result<AssetUri> {
            let node = mount.named_node(name).ok_or("missing resource slot")?;
            let uri = AssetUri::new(uri)?;
            let resource = session
                .tree()
                .texture_resource(node)
                .copied()
                .unwrap_or_default();
            session.tree_mut().set_texture_asset_resource(
                node,
                Some(uri.as_str()),
                resource.with(|resource| resource.resolution = Some(TextureResolution::Loading)),
            )?;
            let path = session.store_mut().path(&format!("$asset::{uri}"));
            let mut runtime = session.runtime();
            let (tree, store) = runtime.frame.tree_store_mut();
            store.replace_bindings(tree, node, [("texture".into(), path, None)]);
            Ok(uri)
        };
        let badge = bind("badge", "asset://ui/badge")?;
        let panel = bind("panel", "ninepatch://ui/panel")?;
        let previews = [
            bind("scene", "scene://preview")?,
            bind("target", "rt://preview")?,
        ];
        let banner = bind("banner", "asset://events/banner")?;
        let mut console = Self {
            session,
            mount,
            badge,
            panel,
            previews,
            banner,
            generation: 0,
            pending: false,
        };
        console.flush();
        Ok(console)
    }

    fn flush(&mut self) {
        let mut runtime = self.session.runtime();
        let (tree, store) = runtime.frame.tree_store_mut();
        store.flush(tree);
    }

    fn preview(&mut self, id: TextureId) -> bool {
        let mut changed = false;
        for uri in &self.previews {
            changed |= self
                .session
                .store_mut()
                .set_render_target_resolution(uri, TextureResolution::Ready(id))
                .unwrap();
        }
        self.flush();
        changed
    }

    fn request(&mut self) -> u64 {
        self.generation += 1;
        self.pending = true;
        let _ = self
            .session
            .store_mut()
            .set_texture_resolution(&self.banner, TextureResolution::Loading);
        self.flush();
        self.generation
    }

    fn complete(&mut self, generation: u64, upload: impl FnOnce() -> Result<TextureId>) -> bool {
        // Check before registration so stale bytes never consume a renderer slot.
        if !self.pending || generation != self.generation {
            return false;
        }
        self.pending = false;
        let resolution = match upload() {
            Ok(id) => TextureResolution::Ready(id),
            Err(error) => {
                eprintln!("Banner unavailable: {error}");
                TextureResolution::Error
            }
        };
        let _ = self
            .session
            .store_mut()
            .set_texture_resolution(&self.banner, resolution);
        self.flush();
        true
    }

    fn draw(&mut self) -> Result<&DrawList> {
        let input = SurfaceFrameInput::new(
            self.mount.root(),
            ViewportMetrics::new(SIZE.map(|n| n as f32)),
            1.0,
            0.0,
        );
        self.session.step_bundle(&mut self.mount, input)?;
        Ok(self.session.draw_list())
    }
}

pub fn run() -> Result<()> {
    let mut ui = Console::new()?;
    let mut gpu = Gpu::new()?;
    ui.session
        .text_mut()
        .register_font_bytes(ttf_noto_sans::REGULAR);
    let codec = producer::compression(gpu.device.features());
    ui.atlas(codec, |format, bytes| gpu.upload([32, 16], format, bytes))?;
    let first = gpu.preview([100, 66])?;
    ui.preview(first);
    let old = ui.request();
    let delayed = std::thread::spawn(move || (old, [220, 80, 36, 255]));
    let current = ui.request();
    let ready = std::thread::spawn(move || (current, [12, 96, 83, 255]));
    let mut registered_banner = None;
    let _ = ui.draw()?;
    let revision = ui.session.tree().settled_layout_revision();
    println!("Shared page: {codec:?} (None means RGBA). Banner loading.");
    for job in [ready, delayed] {
        let (generation, pixels) = job.join().map_err(|_| "banner worker stopped")?;
        let accepted = ui.complete(generation, || {
            let id = gpu.upload([1, 1], RGBA, &pixels)?;
            registered_banner = Some(id);
            Ok(id)
        });
        println!(
            "Banner request {generation}: {}",
            if accepted {
                "accepted"
            } else {
                "stale, discarded"
            }
        );
    }
    ui.preview(gpu.preview([200, 132])?);
    assert!(gpu.renderer.unregister_external_texture(first));
    let failed = ui.request();
    assert!(
        gpu.renderer
            .unregister_external_texture(registered_banner.ok_or("banner upload failed")?)
    );
    ui.complete(failed, || Err("simulated outage".into()));
    println!(
        "Error fallback: {} draw commands",
        ui.draw()?.commands().len()
    );
    let retry = ui.request();
    ui.complete(retry, || gpu.upload([1, 1], RGBA, &[12, 96, 83, 255]));
    let banner = ui.mount.named_node("banner").ok_or("missing banner")?;
    if ui.session.tree().resource_status(banner) != Some(fret_core::ResourceStatus::Ready) {
        return Err("banner retry failed".into());
    }
    let _ = ui.draw()?;
    assert_eq!(ui.session.tree().settled_layout_revision(), revision);
    let surface = UiSurface::Offscreen {
        width: 480.,
        height: 320.,
        scale_factor: 1.,
    };
    let output = gpu.texture(
        SIZE,
        RGBA,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let mut state = gpu.renderer.create_pass_state();
    gpu.renderer.prepare_with_resolver(
        &mut state,
        &gpu.queue,
        ui.session.draw_list(),
        PassTargetKey::new(RGBA),
        surface,
        ui.session.text(),
    )?;
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &output.create_view(&Default::default()),
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        gpu.renderer
            .render_screen(&state, &mut UiRenderPass::new(&mut pass, SIZE))?;
    }
    let pixels = Rgba8Readback::new(SIZE, &gpu.device.limits())?.read(
        &gpu.device,
        &gpu.queue,
        encoder,
        &output,
    )?;
    if let Some(path) = std::env::args_os().nth(1) {
        let mut png = png::Encoder::new(std::fs::File::create_new(path)?, SIZE[0], SIZE[1]);
        png.set_color(png::ColorType::Rgba);
        png.write_header()?.write_image_data(&pixels)?;
    }
    println!("Retry ready. Preview resized without relayout (revision {revision:?}).");
    Ok(())
}
