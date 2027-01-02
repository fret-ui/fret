use std::{sync::mpsc, time::Duration};

use fret_a11y::Accessibility;
use fret_core::{InputEvent, InputResponse, NodeId, UiTree, text::TextLayoutCache};
use fret_render::UiSurface;

use super::{
    gpu::Gpu,
    hud::{Hud, Result, SIZE},
};

#[path = "../support/custom_pass_host.rs"]
mod custom_pass_host;
use custom_pass_host::{CustomPassScene, WindowSpec};

pub fn capture_reel(dir: &std::path::Path) -> Result<()> {
    capture_frames(dir, SIZE, true)
}

pub fn capture_ux(dir: &std::path::Path) -> Result<()> {
    capture_frames(dir, [960, 640], false)
}

fn capture_frames(dir: &std::path::Path, size: [u32; 2], reel: bool) -> Result<()> {
    use std::fmt::Write as _;

    use fret_core::{KeyCode, KeyStroke, Modifiers as CoreModifiers, SeatId, input::GamepadAxis};
    use fret_render::UiSurface;

    std::fs::create_dir_all(dir)?;
    let mut hud = Hud::new()?;
    let surface = UiSurface::ScreenOverlay {
        width: size[0] as f32,
        height: size[1] as f32,
        scale_factor: 1.0,
    };
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let mut gpu = Gpu::new(&adapter, format, &hud)?;

    let extent = wgpu::Extent3d {
        width: size[0],
        height: size[1],
        depth_or_array_layers: 1,
    };
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("fret.phantom_hud.capture_target"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor {
        label: Some("fret.phantom_hud.capture_view"),
        ..Default::default()
    });
    let stride = (size[0] * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("fret.phantom_hud.capture_readback"),
        size: u64::from(stride) * u64::from(size[1]),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut delays = String::new();
    let mut index = 0usize;
    let mut snap = |hud: &mut Hud, gpu: &mut Gpu, dt_ms: u64, delay_ms: u32| -> Result<()> {
        hud.advance(surface, Duration::from_millis(dt_ms))?;
        gpu.draw(hud, &view, surface)?;
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("fret.phantom_hud.capture_copy"),
            });
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            extent,
        );
        let submission = gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = mpsc::channel();
        staging.map_async(wgpu::MapMode::Read, .., move |res| {
            let _ = tx.send(res);
        });
        gpu.device
            .poll(wgpu::PollType::Wait {
                submission_index: submission,
                timeout: Some(Duration::from_secs(10)),
            })
            .map_err(|e| format!("GPU poll failed: {e:?}"))?;
        rx.recv()??;
        let rgba: Vec<u8> = {
            let mapped = staging.get_mapped_range(..)?;
            mapped
                .chunks_exact(stride as usize)
                .flat_map(|row| row[..size[0] as usize * 4].iter().copied())
                .collect()
        };
        staging.unmap();
        let name = if reel {
            format!("f{index:03}.png")
        } else {
            "phantom-transmission.png".into()
        };
        let file = std::fs::File::create(dir.join(&name))?;
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), size[0], size[1]);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(&rgba)?;
        let _ = writeln!(delays, "{name} {delay_ms}");
        index += 1;
        Ok(())
    };

    if !reel {
        hud.advance(surface, Duration::from_secs(3))?;
        let _ = hud.dispatch(InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Character("r".into()), CoreModifiers::default()),
            repeat: false,
        })?;
        snap(&mut hud, &mut gpu, 2_500, 0)?;
        report_frame(gpu.frame_stats());
        return Ok(());
    }

    // 1. Live Reverse-Z 3D arena orbit + radial cooldown filling to Ready
    for _ in 0..10 {
        snap(&mut hud, &mut gpu, 95, 75)?;
    }

    // 2. Press R -> Dialogue box with wave-effect typewriter reveal
    let _ = hud.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Character("r".into()), CoreModifiers::default()),
        repeat: false,
    })?;
    for step in 0..12 {
        snap(&mut hud, &mut gpu, 140, if step == 11 { 180 } else { 75 })?;
    }
    let _ = hud.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Character("r".into()), CoreModifiers::default()),
        repeat: false,
    })?;

    hud.advance(surface, Duration::from_millis(400))?;

    // 3. Focus HoldButton and hold 750ms in <=50ms steps -> triggers frosted BackdropBlur + DstIn alpha cut-in!
    if let Some(trigger) = hud.node("ult-trigger") {
        let _ = hud.tree.set_focus_in(hud.root(), trigger);
    }
    let _ = hud.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::GamepadSouth, CoreModifiers::default()),
        repeat: false,
    })?;
    for step in 0..16 {
        if step % 2 == 1 {
            snap(&mut hud, &mut gpu, 50, 70)?;
        } else {
            hud.advance(surface, Duration::from_millis(50))?;
        }
    }
    let _ = hud.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke::logical(KeyCode::GamepadSouth, CoreModifiers::default()),
    })?;
    // Capture frosted BackdropBlur cut-in over live orbiting 3D arena
    for step in 0..10 {
        snap(&mut hud, &mut gpu, 95, if step == 4 { 240 } else { 85 })?;
    }
    // Let cut-in finish
    hud.advance(surface, Duration::from_millis(800))?;

    // 4. Open RadialMenu via Gamepad Right Stick and sweep sectors
    for &(sx, sy) in &[
        (0.0_f32, -0.9_f32),
        (0.9, 0.0),
        (0.0, 0.9),
        (-0.9, 0.0),
        (0.7, -0.7),
    ] {
        let _ = hud.dispatch(InputEvent::GamepadAxis {
            seat: SeatId::PRIMARY,
            axis: GamepadAxis::RightStickX,
            value: sx,
        })?;
        let _ = hud.dispatch(InputEvent::GamepadAxis {
            seat: SeatId::PRIMARY,
            axis: GamepadAxis::RightStickY,
            value: sy,
        })?;
        snap(&mut hud, &mut gpu, 95, 110)?;
        snap(&mut hud, &mut gpu, 95, 110)?;
    }
    let _ = hud.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Enter, CoreModifiers::default()),
        repeat: false,
    })?;
    for _ in 0..4 {
        snap(&mut hud, &mut gpu, 95, 95)?;
    }

    std::fs::write(dir.join("delays.txt"), delays)?;
    println!(
        "Captured {index} phantom_hud reel frames to {}",
        dir.display()
    );
    report_frame(gpu.frame_stats());
    Ok(())
}

fn report_frame(stats: fret_wgpu::FrameStats) {
    println!(
        "Phantom HUD UI frame — {} viewport pixels, {} shaded pixels, {:.2}× overdraw, {} pass pixels, {} estimated peak VRAM bytes",
        stats.viewport_pixels,
        stats.estimated_shaded_pixels,
        stats.estimated_overdraw(),
        stats.pass_pixel_traffic,
        stats.peak_vram_estimate_bytes,
    );
}

pub fn run() -> Result<()> {
    custom_pass_host::run(|| {
        Ok(ArenaScene {
            hud: Hud::new()?,
            trace_cues: std::env::var_os("FRET_PHANTOM_HUD_CUES").is_some(),
        })
    })
}

struct ArenaScene {
    hud: Hud,
    trace_cues: bool,
}

impl CustomPassScene for ArenaScene {
    type Gpu = Gpu;

    fn spec(&self) -> WindowSpec {
        WindowSpec {
            title: "Phantom // Rift — The Cinder Vault",
            size: SIZE,
            min_size: [960, 640],
            validation_error: "invalid Vault surface",
        }
    }

    fn new_gpu(&self, adapter: &wgpu::Adapter, format: wgpu::TextureFormat) -> Result<Self::Gpu> {
        Gpu::new(adapter, format, &self.hud)
    }

    fn gpu_device(gpu: &Self::Gpu) -> &wgpu::Device {
        &gpu.device
    }

    fn gpu_queue(gpu: &Self::Gpu) -> &wgpu::Queue {
        &gpu.queue
    }

    fn tree_mut(&mut self) -> &mut UiTree {
        &mut self.hud.tree
    }

    fn a11y_parts(&mut self) -> (&UiTree, NodeId, &mut TextLayoutCache) {
        let root = self.hud.root();
        (&self.hud.tree, root, &mut self.hud.text)
    }

    fn dispatch(&mut self, event: InputEvent) -> Result<InputResponse> {
        self.hud.dispatch(event)
    }

    fn accessibility_action(
        &mut self,
        a11y: &Accessibility,
        request: accesskit::ActionRequest,
    ) -> Result<()> {
        self.hud.accessibility_action(a11y, request)
    }

    fn clamp_dt(&self, dt: Duration) -> Duration {
        dt.min(Duration::from_millis(50))
    }

    fn request_redraw_on_input(&self) -> bool {
        false
    }

    fn advance(&mut self, surface: UiSurface, dt: Duration) -> Result<()> {
        self.hud.advance(surface, dt)
    }

    fn draw(
        &mut self,
        gpu: &mut Self::Gpu,
        target: &wgpu::Texture,
        surface: UiSurface,
    ) -> Result<()> {
        gpu.draw(
            &mut self.hud,
            &target.create_view(&wgpu::TextureViewDescriptor {
                label: Some("fret.phantom_hud.surface_view"),
                ..Default::default()
            }),
            surface,
        )?;
        Ok(())
    }

    fn after_draw(&mut self) {
        for cue in self.hud.tree.drain_cues() {
            if self.trace_cues {
                eprintln!(
                    "{} ({:?}, {:?})",
                    cue.cue().0,
                    cue.source_kind(),
                    cue.haptic()
                );
            }
        }
    }
}
