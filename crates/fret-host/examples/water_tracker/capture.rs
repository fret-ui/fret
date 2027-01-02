#[cfg(feature = "backend-wgpu")]
use std::{fs, io::BufWriter, time::Instant};
use std::{path::Path, time::Duration};

use fret_render::UiSurface;
#[cfg(feature = "backend-wgpu")]
use fret_wgpu::{FrameStats, Rgba8Readback};

use super::{Result, SIZE};
#[cfg(feature = "backend-wgpu")]
use super::{
    Tracker,
    gpu::{CAPTURE_FORMAT, Gpu},
};

#[allow(dead_code)]
pub const STEP: Duration = Duration::from_nanos(16_666_667);
#[allow(dead_code)]
pub const OUTPUT: [u32; 2] = [SIZE[0] * 2, SIZE[1] * 2];
#[allow(dead_code)]
pub const SURFACE: UiSurface = UiSurface::Offscreen {
    width: SIZE[0] as f32,
    height: SIZE[1] as f32,
    scale_factor: 2.0,
};

#[cfg(not(feature = "backend-wgpu"))]
pub fn capture(_dir: &Path) -> Result<()> {
    Err("--capture requires the backend-wgpu feature".into())
}

#[cfg(feature = "backend-wgpu")]
pub fn capture(dir: &Path) -> Result<()> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let info = adapter.get_info();
    println!(
        "Capturing water tracker on {} ({:?})",
        info.name, info.backend
    );
    let mut gpu = Gpu::new(&adapter, CAPTURE_FORMAT)?;
    let mut tracker = Tracker::with_pond(super::Pond::at_doses(4))?;
    fs::create_dir_all(dir)?;

    tracker.frame(SURFACE, Duration::ZERO)?;
    let [w, h] = OUTPUT.map(|n| n as usize);
    let mut sheet = [244, 242, 230, 255].repeat(6 * w * h);
    let caption = tracker.store.path("water.caption");
    for (i, (file, title, frames)) in [
        ("01-pouring.png", "01    Pour", 14),
        ("02-splash-foam.png", "02    Impact", 45),
        ("03-slosh-tilt.png", "03    Slosh", 59),
        ("04-goal-leap.png", "04    Goal reached", 84),
        ("05-undo-vortex.png", "05    Undo", 19),
        ("06-window-shake.png", "06    Window shake", 11),
    ]
    .into_iter()
    .enumerate()
    {
        if i == 5 {
            let start = Instant::now();
            tracker.on_window_moved([0, 0], 2.0, start);
            tracker.on_window_moved([-32, 0], 2.0, start + STEP);
            advance(&mut tracker, 1)?;
            tracker.on_window_moved([68, 0], 2.0, start + STEP * 2);
        } else if i == 4 {
            tracker.click("undo")?;
            advance(&mut tracker, 90)?;
            tracker.click("undo")?;
        } else {
            tracker.click("add")?;
        }
        tracker.dispatch(super::InputEvent::PointerLeave {
            id: super::PointerId::Mouse,
        })?;
        advance(&mut tracker, frames)?;
        if i == 2 {
            let water = tracker.mount.named_node("water").ok_or("missing water")?;
            let bounds = tracker.tree.bounds(water).ok_or("missing water layout")?;
            let point = [
                bounds.x + 0.4 * bounds.width,
                bounds.y + 0.75 * bounds.height,
            ];
            let delta = [0.075 * bounds.width, 0.08 * bounds.height];
            tracker
                .dispatch(super::PointerPhase::Move(delta).at(super::PointerId::Mouse, point))?;
            advance(&mut tracker, 13)?;
        }
        write_png(&dir.join(file), OUTPUT, &render(&mut gpu, &tracker)?.0)?;
        let _ = tracker.store.set(caption, title.into());
        tracker.mount.flush(&mut tracker.tree, &mut tracker.store)?;
        tracker.frame(SURFACE, Duration::ZERO)?;
        let labeled = render(&mut gpu, &tracker)?.0;
        let x = (i % 3) * w;
        for (y, row) in labeled.chunks_exact(4 * w).enumerate() {
            let offset = 4 * ((i / 3 * h + y) * 3 * w + x);
            sheet[offset..offset + row.len()].copy_from_slice(row);
        }
        let _ = tracker.store.set(caption, "".into());
        tracker.mount.flush(&mut tracker.tree, &mut tracker.store)?;
        advance(&mut tracker, 110)?;
    }
    write_png(
        &dir.join("water_tracker_sheet.png"),
        [3 * OUTPUT[0], 2 * OUTPUT[1]],
        &sheet,
    )
}

#[cfg(feature = "backend-wgpu")]
fn advance(tracker: &mut Tracker, frames: usize) -> Result<()> {
    for _ in 0..frames {
        tracker.frame(SURFACE, STEP)?;
    }
    Ok(())
}

#[cfg(feature = "backend-wgpu")]
pub fn render(gpu: &mut Gpu, tracker: &Tracker) -> Result<(Vec<u8>, FrameStats)> {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("water_tracker.capture_target"),
        size: wgpu::Extent3d {
            width: OUTPUT[0],
            height: OUTPUT[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: CAPTURE_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("water_tracker.capture_view"),
        ..Default::default()
    });
    let stats = gpu.draw(tracker, &view, SURFACE)?;
    let readback = Rgba8Readback::new(OUTPUT, &gpu.device.limits())?;
    let encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("water_tracker.readback"),
        });
    let pixels = readback.read(&gpu.device, &gpu.queue, encoder, &texture)?;
    Ok((pixels, stats))
}

#[cfg(feature = "backend-wgpu")]
fn write_png(path: &Path, size: [u32; 2], pixels: &[u8]) -> Result<()> {
    let file = BufWriter::new(fs::File::create(path)?);
    let mut png = png::Encoder::new(file, size[0], size[1]);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()?.write_image_data(pixels)?;
    Ok(())
}
