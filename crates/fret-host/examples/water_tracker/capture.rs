use std::{fs, io::BufWriter, path::Path, time::Duration};

use fret_render::UiSurface;
use fret_wgpu::{FrameStats, Rgba8Readback};

use super::{
    Result, SIZE, Tracker,
    gpu::{CAPTURE_FORMAT, Gpu},
};

pub const STEP: Duration = Duration::from_nanos(16_666_667);
pub const SURFACE: UiSurface = UiSurface::Offscreen {
    width: SIZE[0] as f32,
    height: SIZE[1] as f32,
    scale_factor: 1.0,
};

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
    let mut tracker = Tracker::new()?;
    fs::create_dir_all(dir)?;

    tracker.frame(SURFACE, Duration::ZERO)?;
    let initial = render(&mut gpu, &tracker)?.0;
    tracker.click("add")?;
    advance(&mut tracker, 24)?;
    let pouring = render(&mut gpu, &tracker)?.0;
    for _ in 0..2 {
        advance(&mut tracker, 32)?;
        tracker.click("add")?;
    }
    advance(&mut tracker, 72)?;
    let high_fill = render(&mut gpu, &tracker)?.0;

    let frames = [
        ("01-initial.png", initial),
        ("02-pouring.png", pouring),
        ("03-high-fill.png", high_fill),
    ];
    for (name, pixels) in &frames {
        write_png(&dir.join(name), SIZE, pixels)?;
    }
    const GUTTER: usize = 12;
    let [width, height] = SIZE.map(|n| n as usize);
    let sheet_size = [
        width * frames.len() + GUTTER * (frames.len() + 1),
        height + 2 * GUTTER,
    ];
    let mut sheet = [219, 230, 222, 255].repeat(sheet_size[0] * sheet_size[1]);
    for (index, (_, pixels)) in frames.iter().enumerate() {
        for (y, row) in pixels.chunks_exact(width * 4).enumerate() {
            let x = GUTTER + index * (width + GUTTER);
            let offset = ((y + GUTTER) * sheet_size[0] + x) * 4;
            sheet[offset..offset + row.len()].copy_from_slice(row);
        }
    }
    write_png(
        &dir.join("water_tracker_sheet.png"),
        sheet_size.map(|n| n as u32),
        &sheet,
    )
}

fn advance(tracker: &mut Tracker, frames: usize) -> Result<()> {
    for _ in 0..frames {
        tracker.frame(SURFACE, STEP)?;
    }
    Ok(())
}

pub fn render(gpu: &mut Gpu, tracker: &Tracker) -> Result<(Vec<u8>, FrameStats)> {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("water_tracker.capture_target"),
        size: wgpu::Extent3d {
            width: SIZE[0],
            height: SIZE[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: CAPTURE_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("water_tracker.capture_view"),
        ..Default::default()
    });
    let stats = gpu.draw(tracker, &view, SURFACE)?;
    let readback = Rgba8Readback::new(SIZE, &gpu.device.limits())?;
    let encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("water_tracker.readback"),
        });
    let pixels = readback.read(&gpu.device, &gpu.queue, encoder, &texture)?;
    Ok((pixels, stats))
}

fn write_png(path: &Path, size: [u32; 2], pixels: &[u8]) -> Result<()> {
    let file = BufWriter::new(fs::File::create(path)?);
    let mut png = png::Encoder::new(file, size[0], size[1]);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()?.write_image_data(pixels)?;
    Ok(())
}
