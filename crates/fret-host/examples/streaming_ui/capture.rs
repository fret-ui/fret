use std::path::Path;
#[cfg(any(test, feature = "backend-wgpu"))]
use std::time::{Duration, Instant};
#[cfg(feature = "backend-wgpu")]
use std::{fs, io::BufWriter};

#[cfg(any(test, feature = "backend-wgpu"))]
use fret_base::PartId;
#[cfg(any(test, feature = "backend-wgpu"))]
use fret_core::{
    InputEvent, NodeId, PointerButton, PointerId, WakeDemand, input::PointerPhase,
    layout::ViewportMetrics, text::TextLayoutCache,
};
#[cfg(any(test, feature = "backend-wgpu"))]
use fret_data::frame::SurfaceFrameInput;
#[cfg(any(test, feature = "backend-wgpu"))]
use fret_host::{ClipboardService, HostWindowId, SurfaceId, session::HostedSurface};
#[cfg(any(test, feature = "backend-wgpu"))]
use fret_render::UiSurface;
#[cfg(feature = "backend-wgpu")]
use fret_wgpu::{FrameStats, Rgba8Readback};

use super::Result;
#[cfg(feature = "backend-wgpu")]
use super::gpu::{FORMAT, Gpu};
#[cfg(any(test, feature = "backend-wgpu"))]
use super::{Planner, SIZE, SOURCE};

#[cfg(any(test, feature = "backend-wgpu"))]
pub const SURFACE: UiSurface = UiSurface::Offscreen {
    width: SIZE[0] as f32,
    height: SIZE[1] as f32,
    scale_factor: 1.0,
};
#[cfg(any(test, feature = "backend-wgpu"))]
pub const STEP: Duration = Duration::from_nanos(16_666_667);

#[cfg(any(test, feature = "backend-wgpu"))]
pub struct Scene {
    pub planner: Planner,
    pub ui: HostedSurface,
    pub text: TextLayoutCache,
    clipboard: ClipboardService,
    epoch: u64,
    elapsed: Duration,
    origin: Instant,
}

#[cfg(any(test, feature = "backend-wgpu"))]
impl Scene {
    pub fn new() -> Result<Self> {
        let (planner, ui, text) = Planner::new()?;
        let mut scene = Self {
            planner,
            ui,
            text,
            clipboard: ClipboardService::default(),
            epoch: 0,
            elapsed: Duration::ZERO,
            origin: Instant::now(),
        };
        scene.frame(Duration::ZERO)?;
        Ok(scene)
    }

    pub fn frame(&mut self, dt: Duration) -> Result<()> {
        self.elapsed += dt;
        self.epoch += 1;
        self.ui.tree.admit_anim_frame_requests(self.ui.root);
        self.planner.advance(&mut self.ui, dt)?;
        self.present(dt)
    }

    fn present(&mut self, dt: Duration) -> Result<()> {
        let input = SurfaceFrameInput::new(
            self.ui.root,
            ViewportMetrics::new(SURFACE.logical_size().into()),
            1.0,
            dt.as_secs_f32(),
        )
        .for_surface(SURFACE)
        .with_frame_epoch(self.epoch);
        self.ui.step_with_app_at(
            SurfaceId::ROOT,
            input,
            self.origin + self.elapsed,
            &mut self.text,
            &mut self.planner,
        )?;
        Ok(())
    }

    pub fn until(&mut self, boundary: usize) -> Result<()> {
        while self.planner.compiler.source().len() < boundary {
            if !self.planner.playing {
                return Err("stream stopped before the requested milestone".into());
            }
            // Only coalesce unobserved test setup and completion, like NativeStream.
            // Keep capture output and all frames during pointer interaction unchanged.
            #[cfg(test)]
            if self.ui.tree.pointer_capture(PointerId::Mouse).is_none() {
                let planner = &mut self.planner;
                let last = planner.boundaries.partition_point(|&end| end < boundary);
                let index = last.min(planner.cursor + 15);
                let end = *planner
                    .boundaries
                    .get(index)
                    .ok_or("invalid stream milestone")?;
                let snapshot = super::stream::snapshot(&mut planner.compiler, end)?;
                let count = index + 1 - planner.cursor;
                planner.cursor = index + 1;
                planner.apply_snapshot(&mut self.ui, snapshot)?;
                planner.status(&mut self.ui)?;
                let dt = Duration::from_secs_f64(count as f64 / f64::from(planner.rate()));
                self.elapsed += dt;
                self.epoch += 1;
                self.ui.tree.admit_anim_frame_requests(self.ui.root);
                self.present(dt)?;
                continue;
            }
            self.frame(STEP)?;
        }
        Ok(())
    }

    pub fn early(&mut self) -> Result<()> {
        let boundary = SOURCE
            .find("Look at the comfort margin")
            .ok_or("missing early prose")?
            + "Look at the comfort margin".len();
        self.until(boundary)
    }

    pub fn finish(&mut self) -> Result<()> {
        self.until(SOURCE.len())?;
        self.settle()
    }

    pub fn settle(&mut self) -> Result<()> {
        for _ in 0..60 {
            self.frame(STEP)?;
        }
        Ok(())
    }

    pub fn node(&self, name: &str) -> Result<NodeId> {
        self.planner
            .content
            .as_ref()
            .and_then(|mount| {
                mount
                    .named_node(name)
                    .or_else(|| self.ui.tree.find_by_key(mount.root(), name))
            })
            .ok_or_else(|| format!("missing streamed &{name}").into())
    }

    #[cfg(test)]
    pub fn text_at(&self, name: &str) -> Result<&str> {
        self.ui
            .tree
            .text_content(self.node(name)?)
            .map(|text| text.as_str())
            .ok_or_else(|| format!("&{name} has no text").into())
    }

    pub fn slider_part(&self, part: &'static str) -> Result<NodeId> {
        let control = self
            .ui
            .controls
            .control(self.node("budget_slider")?)
            .ok_or("missing slider controller")?;
        self.ui
            .controls
            .state(control)
            .and_then(|state| state.part(PartId(part)))
            .ok_or_else(|| format!("missing budget slider {part}").into())
    }

    pub fn budget(&self) -> Result<f64> {
        let control = self
            .ui
            .controls
            .control(self.node("budget_slider")?)
            .ok_or("missing budget controller")?;
        self.ui
            .controls
            .state(control)
            .and_then(|state| state.displayed_value().as_f64())
            .ok_or_else(|| "budget is not numeric".into())
    }

    pub fn event(&mut self, event: InputEvent) -> Result<()> {
        let mut response = self.ui.controls.dispatch(
            &mut self.ui.tree,
            &mut self.ui.store,
            self.ui.root,
            event.clone(),
            Default::default(),
        );
        if !response.consumed {
            return Err("live control did not consume the pointer event".into());
        }
        self.ui.settle_input_with_app(
            &mut self.planner,
            &mut self.clipboard,
            (HostWindowId::PRIMARY, SurfaceId::ROOT),
            Some(&event),
            &mut response,
            &mut self.text,
        );
        self.frame(Duration::ZERO)
    }

    pub fn drag_start(&mut self) -> Result<[f32; 2]> {
        let thumb = self.slider_part("thumb")?;
        let rect = self.ui.tree.bounds(thumb).ok_or("thumb has no layout")?;
        let point = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
        self.event(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point))?;
        Ok(point)
    }

    pub fn drag_move(&mut self, point: [f32; 2], delta: f32) -> Result<[f32; 2]> {
        let next = [point[0] + delta, point[1]];
        self.event(PointerPhase::Move([delta, 0.0]).at(PointerId::Mouse, next))?;
        Ok(next)
    }

    pub fn drag_end(&mut self, point: [f32; 2]) -> Result<()> {
        self.event(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point))
    }

    pub fn parked(&self) -> bool {
        self.ui
            .wake_demand(self.ui.tree.frame_monotonic_ns())
            .demand()
            == WakeDemand::Parked
    }
}

#[cfg(feature = "backend-wgpu")]
pub fn capture(directory: &Path) -> Result<()> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let info = adapter.get_info();
    println!(
        "Capturing streaming_ui on {} ({:?})",
        info.name, info.backend
    );
    let mut gpu = Gpu::new(&adapter)?;
    let mut scene = Scene::new()?;
    scene.early()?;
    let early = render(&mut gpu, &scene)?.0;
    let point = scene.drag_start()?;
    let track_width = scene
        .ui
        .tree
        .bounds(scene.slider_part("track")?)
        .ok_or("missing track bounds")?
        .width;
    let point = scene.drag_move(point, track_width * 0.2)?;
    let dragged = scene.budget()?;
    scene.until(
        SOURCE
            .find("ComparisonRow &lisbon_row")
            .ok_or("missing mid-stream milestone")?,
    )?;
    if scene.budget()? != dragged || scene.ui.tree.pointer_capture(PointerId::Mouse).is_none() {
        return Err("mid-stream drag was not preserved".into());
    }
    let mid = render(&mut gpu, &scene)?.0;
    scene.drag_end(point)?;
    scene.finish()?;
    if !scene.parked() || scene.budget()? != dragged {
        return Err("completed stream failed to settle with the edited budget".into());
    }
    let completed = render(&mut gpu, &scene)?.0;
    fs::create_dir_all(directory)?;
    let frames = [
        ("01-early-stream.png", early),
        ("02-mid-stream-dragged.png", mid),
        ("03-completed.png", completed),
    ];
    for (name, pixels) in &frames {
        write_png(&directory.join(name), SIZE, pixels)?;
    }
    let [width, height] = SIZE.map(|size| size as usize);
    const GUTTER: usize = 16;
    let sheet_size = [width * 3 + GUTTER * 4, height + GUTTER * 2];
    let mut pixels = [223, 230, 225, 255].repeat(sheet_size[0] * sheet_size[1]);
    for (index, (_, frame)) in frames.iter().enumerate() {
        for (row, source) in frame.chunks_exact(width * 4).enumerate() {
            let offset = ((row + GUTTER) * sheet_size[0] + GUTTER + index * (width + GUTTER)) * 4;
            pixels[offset..offset + source.len()].copy_from_slice(source);
        }
    }
    write_png(
        &directory.join("streaming_ui_sheet.png"),
        sheet_size.map(|size| size as u32),
        &pixels,
    )?;
    println!(
        "Saved three streaming frames + streaming_ui_sheet.png; budget USD {dragged:.0}; WakeDemand::Parked"
    );
    Ok(())
}

#[cfg(feature = "backend-wgpu")]
pub fn render(gpu: &mut Gpu, scene: &Scene) -> Result<(Vec<u8>, FrameStats)> {
    let list = scene.ui.draw_list();
    if !list.is_balanced()
        || list.glyphs().is_empty()
        || list.glyphs().iter().any(|glyph| glyph.key.glyph_id == 0)
    {
        return Err("capture draw list is unbalanced or has missing glyphs".into());
    }
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("streaming_ui.capture"),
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
    let stats = gpu.draw(scene, &texture.create_view(&Default::default()), SURFACE)?;
    let readback = Rgba8Readback::new(SIZE, &gpu.device.limits())?;
    let encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("streaming_ui.readback"),
        });
    let pixels = readback.read(&gpu.device, &gpu.queue, encoder, &texture)?;
    Ok((pixels, stats))
}

#[cfg(feature = "backend-wgpu")]
fn write_png(path: &Path, size: [u32; 2], pixels: &[u8]) -> Result<()> {
    let mut encoder = png::Encoder::new(BufWriter::new(fs::File::create(path)?), size[0], size[1]);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(pixels)?;
    Ok(())
}

#[cfg(not(feature = "backend-wgpu"))]
pub fn capture(_directory: &Path) -> Result<()> {
    Err("--capture requires the backend-wgpu feature".into())
}
