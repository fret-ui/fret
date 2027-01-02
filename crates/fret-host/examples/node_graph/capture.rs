use super::Result;
#[cfg(any(test, feature = "backend-wgpu"))]
use super::{HEIGHT, WIDTH, Workbench};
#[cfg(feature = "backend-wgpu")]
use super::{build, fonts};
#[cfg(any(test, feature = "backend-wgpu"))]
use fret_core::{layout::ViewportMetrics, text::TextLayoutCache};
#[cfg(any(test, feature = "backend-wgpu"))]
use fret_data::frame::SurfaceFrameInput;
#[cfg(any(test, feature = "backend-wgpu"))]
use fret_host::{SurfaceId, session::HostedSurface};
#[cfg(any(test, feature = "backend-wgpu"))]
use fret_render::UiSurface;
#[cfg(feature = "backend-wgpu")]
use std::fs;
use std::path::Path;
#[cfg(any(test, feature = "backend-wgpu"))]
use std::time::{Duration, Instant};

#[cfg(feature = "backend-wgpu")]
const TARGET: fret_wgpu::PassTargetKey =
    fret_wgpu::PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
#[cfg(any(test, feature = "backend-wgpu"))]
const SCREEN: UiSurface = UiSurface::Offscreen {
    width: WIDTH as f32,
    height: HEIGHT as f32,
    scale_factor: 1.0,
};

#[cfg(any(test, feature = "backend-wgpu"))]
pub(super) fn step(
    app: &mut Workbench,
    ui: &mut HostedSurface,
    text: &mut TextLayoutCache,
    now: Instant,
    delta: Duration,
) -> Result<()> {
    let input = SurfaceFrameInput::new(
        ui.root,
        ViewportMetrics::new(SCREEN.logical_size().into()),
        SCREEN.scale_factor(),
        delta.as_secs_f32(),
    )
    .for_surface(SCREEN);
    app.prepare_frame(input);
    ui.step_with_app_at(SurfaceId::ROOT, input, now, text, app)?;
    Ok(())
}

#[cfg(feature = "backend-wgpu")]
pub(crate) fn capture(dir: &Path) -> Result<()> {
    let (mut app, mut ui) = build()?;
    let mut text = fonts();
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let info = adapter.get_info();
    if info.device_type == wgpu::DeviceType::Cpu {
        return Err("capture requires a hardware GPU".into());
    }
    println!("Capturing compositor on {} ({:?})", info.name, info.backend);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let mut renderer = fret_wgpu::WgpuUiRenderer::new(&device, &adapter)?;
    app.paint.grid_material = fret_wgpu::register_quad_material(
        &device,
        &mut renderer,
        fret_graph::GRAPH_GRID_MATERIAL,
        fret_graph::GRAPH_GRID_SHADER_WGSL,
    );
    app.paint.wire_material = fret_wgpu::register_quad_material(
        &device,
        &mut renderer,
        fret_graph::GRAPH_WIRE_MATERIAL,
        fret_graph::GRAPH_WIRE_SHADER_WGSL,
    );
    fs::create_dir_all(dir)?;
    let mut now = Instant::now();
    let mut sphere = super::app::Sphere::new(&device, &mut renderer);
    for theme in ["dark", "light", "contrast"] {
        app.command(&mut ui, theme);
        for delta in [
            Duration::ZERO,
            Duration::from_millis(200),
            Duration::from_millis(200),
        ] {
            now += delta;
            step(&mut app, &mut ui, &mut text, now, delta)?;
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        sphere.draw(&queue, &mut encoder, app.material);
        queue.submit([encoder.finish()]);
        render_png(
            &device,
            &queue,
            &mut renderer,
            &ui,
            &text,
            SCREEN,
            &dir.join(format!("node-graph-{theme}.png")),
        )?;
    }
    Ok(())
}
#[cfg(feature = "backend-wgpu")]
fn render_png(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    ui: &HostedSurface,
    text_cache: &TextLayoutCache,
    screen: UiSurface,
    out_path: &Path,
) -> Result<()> {
    let (logical_w, logical_h) = screen.logical_size();
    let scale = screen.scale_factor();
    let width = (logical_w * scale).round() as u32;
    let height = (logical_h * scale).round() as u32;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Compositor"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TARGET.color_format(),
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    let mut pass = renderer.create_pass_state();
    pass.set_glyph_display_transfer(fret_render::ColorTransfer::Srgb);
    let mut stats = renderer.prepare_with_resolver(
        &mut pass,
        queue,
        ui.draw_list(),
        TARGET,
        screen,
        text_cache,
    )?;
    // Drain per-frame glyph rasterization budget so cold first frames capture every glyph cleanly.
    for _ in 0..8 {
        if stats.deferred_glyph_rasters == 0 {
            break;
        }
        stats = renderer.prepare_with_resolver(
            &mut pass,
            queue,
            ui.draw_list(),
            TARGET,
            screen,
            text_cache,
        )?;
    }
    if stats.draw_calls == 0 {
        return Err(format!("rendered zero draw calls for {}", out_path.display()).into());
    }
    if stats.deferred_glyph_rasters != 0 {
        return Err(format!(
            "{}: {} glyphs still deferred after warm-up passes",
            out_path.display(),
            stats.deferred_glyph_rasters
        )
        .into());
    }
    let mut encoder = device.create_command_encoder(&Default::default());
    renderer.prepare_layers(
        &mut pass,
        &mut encoder,
        [width, height],
        fret_wgpu::BackdropSource::Clear(wgpu::Color::BLACK),
    )?;
    {
        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        renderer.render_screen(
            &pass,
            &mut fret_wgpu::UiRenderPass::new(&mut rpass, [width, height]),
        )?;
    }

    let pixels = fret_wgpu::Rgba8Readback::new([width, height], &device.limits())?
        .read(device, queue, encoder, &texture)?;
    let mut png = png::Encoder::new(
        std::io::BufWriter::new(fs::File::create(out_path)?),
        width,
        height,
    );
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    let mut writer = png.write_header()?;
    writer.write_image_data(&pixels)?;
    writer.finish()?;
    println!(
        "{} {width}x{height}, {} deferred glyphs",
        out_path.display(),
        stats.deferred_glyph_rasters
    );
    Ok(())
}

#[cfg(not(feature = "backend-wgpu"))]
pub(crate) fn capture(_dir: &Path) -> Result<()> {
    Err("--capture requires the backend-wgpu feature".into())
}
