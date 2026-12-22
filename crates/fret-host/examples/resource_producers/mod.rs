mod producer;
#[cfg(test)]
mod tests;

use fret_core::{
    TextureResolution, TextureResource, UiTree,
    layout::{LayoutPass, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    text::TextLayoutCache,
};
use fret_data::{
    DataStore,
    asset::AssetUri,
    parse_blueprint,
    patch::{MountedBlueprint, mount_blueprint},
};
use fret_render::{DrawList, TextureId, UiSurface};
use fret_wgpu::{PassTargetKey, Rgba8Readback, UiRenderPass};
use producer::{Gpu, RGBA};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SIZE: [u32; 2] = [480, 320];

struct Console {
    tree: UiTree,
    store: DataStore,
    mount: MountedBlueprint,
    badge: AssetUri,
    panel: AssetUri,
    previews: [AssetUri; 2],
    banner: AssetUri,
    generation: u64,
    pending: bool,
}

impl Console {
    fn new() -> Result<Self> {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mount = mount_blueprint(
            &mut tree,
            &mut store,
            parse_blueprint(include_str!("scene.fret"))?,
            "Console",
            None,
        )?;
        // Producer URIs belong to the engine, outside the package asset table.
        let mut bind = |name: &str, uri: &str| -> Result<AssetUri> {
            let node = mount.named_node(name).ok_or("missing resource slot")?;
            let uri = AssetUri::new(uri)?;
            let resource = tree.texture_resource(node).copied().unwrap_or_default();
            tree.set_texture_asset_resource(
                node,
                Some(uri.as_str()),
                TextureResource {
                    resolution: Some(TextureResolution::Loading),
                    ..resource
                },
            )?;
            let path = store.path(&format!("$asset::{uri}"));
            store.replace_bindings(&tree, node, [("texture".into(), path, None)]);
            Ok(uri)
        };
        let badge = bind("badge", "asset://ui/badge")?;
        let panel = bind("panel", "ninepatch://ui/panel")?;
        let previews = [
            bind("scene", "scene://preview")?,
            bind("target", "rt://preview")?,
        ];
        let banner = bind("banner", "asset://events/banner")?;
        store.flush(&mut tree);
        Ok(Self {
            tree,
            store,
            mount,
            badge,
            panel,
            previews,
            banner,
            generation: 0,
            pending: false,
        })
    }

    fn preview(&mut self, id: TextureId) -> bool {
        let mut changed = false;
        for uri in &self.previews {
            changed |= self
                .store
                .set_render_target_resolution(uri, TextureResolution::Ready(id))
                .unwrap();
        }
        self.store.flush(&mut self.tree);
        changed
    }

    fn request(&mut self) -> u64 {
        self.generation += 1;
        self.pending = true;
        let _ = self
            .store
            .set_texture_resolution(&self.banner, TextureResolution::Loading);
        self.store.flush(&mut self.tree);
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
        let _ = self.store.set_texture_resolution(&self.banner, resolution);
        self.store.flush(&mut self.tree);
        true
    }

    fn draw(&mut self, text: &mut TextLayoutCache) -> DrawList {
        self.tree.layout(
            LayoutPass::new(ViewportMetrics::new(SIZE.map(|n| n as f32))).with_text(text, 1.0),
        );
        let mut list = DrawList::new();
        extract_draw_list(
            &self.tree,
            self.mount.root(),
            text,
            &mut PaintCache::new(),
            1.0,
            &mut list,
        );
        list
    }
}

pub fn run() -> Result<()> {
    let mut ui = Console::new()?;
    let mut gpu = Gpu::new()?;
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    let codec = producer::compression(gpu.device.features());
    ui.atlas(codec, |format, bytes| gpu.upload([32, 16], format, bytes))?;
    let first = gpu.preview([100, 66])?;
    ui.preview(first);
    let old = ui.request();
    let delayed = std::thread::spawn(move || (old, [220, 80, 36, 255]));
    let current = ui.request();
    let ready = std::thread::spawn(move || (current, [12, 96, 83, 255]));
    let mut registered_banner = None;
    let _ = ui.draw(&mut text);
    let revision = ui.tree.settled_layout_revision();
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
        ui.draw(&mut text).commands().len()
    );
    let retry = ui.request();
    ui.complete(retry, || gpu.upload([1, 1], RGBA, &[12, 96, 83, 255]));
    let banner = ui.mount.named_node("banner").ok_or("missing banner")?;
    if ui.tree.resource_status(banner) != Some(fret_core::ResourceStatus::Ready) {
        return Err("banner retry failed".into());
    }
    let list = ui.draw(&mut text);
    assert_eq!(ui.tree.settled_layout_revision(), revision);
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
        &list,
        PassTargetKey::new(RGBA),
        surface,
        &text,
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
