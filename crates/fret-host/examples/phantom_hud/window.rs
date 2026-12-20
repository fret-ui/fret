use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use accesskit_xplat::{Adapter, EventHandler, WindowEvent as AccessEvent};
use fret_a11y::{Accessibility, GraftTarget};
use fret_core::{InputEvent, InputResponse, NodeId, PointerId};
use fret_host::session::{NativeKey, SurfaceCoordinates};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ButtonSource, MouseButton, PointerKind, PointerSource, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    raw_window_handle::HasWindowHandle,
    window::{Window, WindowAttributes, WindowId},
};

use super::{
    gpu::Gpu,
    hud::{Hud, PointerAnchor, Result, SIZE},
};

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
                submission_index: Some(submission),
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
    let mut event_loop = EventLoop::new()?;
    let (sender, events) = mpsc::channel();
    let mut app = App {
        access: Arc::new(AccessHandler {
            sender,
            proxy: event_loop.create_proxy(),
        }),
        events,
        window: None,
        error: None,
    };
    event_loop
        .run_on_demand_ext()
        .ok_or("this example requires an on-demand event loop")?
        .run_app_on_demand(&mut app)?;
    app.error.map_or(Ok(()), Err)
}

struct App {
    access: Arc<AccessHandler>,
    events: mpsc::Receiver<AccessEvent>,
    window: Option<ArenaWindow>,
    error: Option<Box<dyn std::error::Error>>,
}

struct AccessHandler {
    sender: mpsc::Sender<AccessEvent>,
    proxy: EventLoopProxy,
}

impl EventHandler for AccessHandler {
    fn handle_accesskit_event(&self, event: AccessEvent) {
        if self.sender.send(event).is_ok() {
            self.proxy.wake_up();
        }
    }
}

impl App {
    fn stop(&mut self, event_loop: &dyn ActiveEventLoop, error: Box<dyn std::error::Error>) {
        self.error = Some(error);
        event_loop.exit();
    }

    fn accessibility_event(&mut self, event_loop: &dyn ActiveEventLoop, event: AccessEvent) {
        let Some(window) = self.window.as_mut() else {
            return;
        };
        let result = match event {
            AccessEvent::InitialTreeRequested => {
                window.a11y.set_active(true);
                Ok(())
            }
            AccessEvent::AccessibilityDeactivated => {
                window.a11y.set_active(false);
                Ok(())
            }
            AccessEvent::ActionRequested(request) => {
                window.hud.accessibility_action(&window.a11y, request)
            }
        };
        if let Err(error) = result.and_then(|()| window.redraw()) {
            self.stop(event_loop, error);
        }
    }
}

impl ApplicationHandler for App {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.window.is_none() {
            match ArenaWindow::new(event_loop, self.access.clone()) {
                Ok(window) => self.window = Some(window),
                Err(error) => self.stop(event_loop, error),
            }
        }
    }

    fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(window) = self.window.as_mut().filter(|w| w.window.id() == id) else {
            return;
        };
        if let WindowEvent::Focused(focused) = &event {
            window.adapter.set_focus(*focused);
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            event => {
                if let Err(error) = window.event(event) {
                    self.stop(event_loop, error);
                }
            }
        }
    }

    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        if let Some(window) = &self.window
            && window.graphics.errors.needs_recovery()
        {
            window.window.request_redraw();
        }
        while let Ok(event) = self.events.try_recv() {
            self.accessibility_event(event_loop, event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        let Some(window) = &mut self.window else {
            return;
        };
        let mut gamepad_events = Vec::new();
        window
            .overlay
            .gamepads
            .poll(|event| gamepad_events.push(event));
        for event in gamepad_events {
            if let Some(input) = event.apply_to(&mut window.hud.tree, NodeId::default())
                && window.window.has_focus()
                && let Err(error) = window.hud.dispatch(input)
            {
                self.stop(event_loop, error);
                return;
            }
        }
        let now = Instant::now();
        let frame = window
            .overlay
            .drawable(window.window.as_ref())
            .then(|| window.clock + Duration::from_millis(16));
        if frame.is_some_and(|time| time <= now) {
            window.window.request_redraw();
        }
        let deadline = frame
            .filter(|t| *t > now)
            .into_iter()
            .chain(window.overlay.gamepads.poll_deadline(now))
            .min();
        event_loop.set_control_flow(deadline.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}

struct ArenaWindow {
    adapter: Adapter,
    window: Arc<dyn Window>,
    graphics: OverlayGpu,
    proxy: winit::event_loop::EventLoopProxy,
    hud: Hud,
    a11y: Accessibility,
    clock: Instant,
    overlay: OverlayWindowAdapter<PointerAnchor>,
    trace_cues: bool,
}

impl ArenaWindow {
    fn new(event_loop: &dyn ActiveEventLoop, access: Arc<AccessHandler>) -> Result<Self> {
        let window: Arc<dyn Window> = Arc::from(
            event_loop.create_window(
                WindowAttributes::default()
                    .with_title("Phantom // Rift — The Cinder Vault")
                    .with_visible(false)
                    .with_surface_size(LogicalSize::new(SIZE[0], SIZE[1]))
                    .with_min_surface_size(LogicalSize::new(960, 640)),
            )?,
        );
        let mut adapter = Adapter::with_combined_handler(window.window_handle()?.as_raw(), access);
        adapter.set_focus(window.has_focus());
        let hud = Hud::new()?;
        let proxy = event_loop.create_proxy();
        let graphics = OverlayGpu::create(&window, proxy.clone(), |adapter, format| {
            Gpu::new(adapter, format, &hud)
        })?;
        window.set_visible(true);
        Ok(Self {
            window,
            graphics,
            proxy,
            hud,
            adapter,
            a11y: Accessibility::default(),
            clock: Instant::now(),
            overlay: OverlayWindowAdapter::new(),
            trace_cues: std::env::var_os("FRET_PHANTOM_HUD_CUES").is_some(),
        })
    }

    fn coordinates(&self) -> SurfaceCoordinates {
        SurfaceCoordinates::new(
            [self.graphics.config.width, self.graphics.config.height],
            self.window.scale_factor(),
            1.0,
        )
    }

    fn resize(&mut self) {
        let size = self.window.surface_size();
        if size.width > 0 && size.height > 0 {
            let limit = self.graphics.gpu.device.limits().max_texture_dimension_2d;
            self.graphics.config.width = size.width.min(limit);
            self.graphics.config.height = size.height.min(limit);
            self.graphics
                .surface
                .configure(&self.graphics.gpu.device, &self.graphics.config);
        }
    }

    fn event(&mut self, event: WindowEvent) -> Result<()> {
        match event {
            WindowEvent::Occluded(value) => self.overlay.visibility.set_occluded(value),
            WindowEvent::SurfaceResized(_) => self.resize(),
            WindowEvent::ScaleFactorChanged { .. } => {
                self.overlay.input.cursor.reset();
                self.resize();
            }
            WindowEvent::RedrawRequested => self.redraw()?,
            WindowEvent::ModifiersChanged(modifiers) => self.overlay.input.modifiers = modifiers,
            WindowEvent::Focused(focused) => {
                self.overlay.focus(focused);

                self.hud.dispatch(InputEvent::WindowFocus(focused))?;
            }
            WindowEvent::PointerMoved {
                position,
                source: PointerSource::Mouse,
                ..
            } => {
                let point = self.coordinates().logical([position.x, position.y]);
                self.hud.dispatch(self.overlay.input.cursor.moved(point))?;
            }
            WindowEvent::PointerLeft {
                kind: PointerKind::Mouse,
                ..
            } => {
                self.overlay.input.cursor.reset();
                self.hud.dispatch(InputEvent::PointerLeave {
                    id: PointerId::Mouse,
                })?;
            }
            WindowEvent::PointerButton {
                state,
                position,
                button: ButtonSource::Mouse(MouseButton::Left),
                ..
            } => {
                let point = self.coordinates().logical([position.x, position.y]);
                self.hud
                    .dispatch(self.overlay.input.cursor.button(point, state.is_pressed()))?;
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                let mut error = None;
                NativeKey::from_winit(&event, self.overlay.input.modifiers, is_synthetic).dispatch(
                    |event| match self.hud.dispatch(event) {
                        Ok(response) => response,
                        Err(failure) => {
                            error = Some(failure);
                            InputResponse::default()
                        }
                    },
                );
                if let Some(error) = error {
                    return Err(error);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn redraw(&mut self) -> Result<()> {
        if !self.overlay.drawable(self.window.as_ref()) {
            return Ok(());
        }
        if self.graphics.errors.needs_recovery() {
            self.graphics =
                OverlayGpu::create(&self.window, self.proxy.clone(), |adapter, format| {
                    Gpu::new(adapter, format, &self.hud)
                })?;
        }
        let size = self.window.surface_size();
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
        let (frame, suboptimal) = match self.graphics.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => (frame, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => (frame, true),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.resize();
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                self.clock = Instant::now();
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                self.overlay.visibility.set_occluded(true);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => return Err("invalid Vault surface".into()),
        };
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(std::mem::replace(&mut self.clock, now))
            .min(Duration::from_millis(50));
        let surface = self.coordinates().surface();
        self.hud.advance(surface, dt)?;
        self.graphics.gpu.draw(
            &mut self.hud,
            &frame.texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("fret.phantom_hud.surface_view"),
                ..Default::default()
            }),
            surface,
        )?;
        self.a11y.update_if_active(
            &self.hud.tree,
            self.hud.root(),
            &mut self.hud.text,
            GraftTarget {
                tree_id: accesskit::TreeId::ROOT,
                scale: self.window.scale_factor(),
            },
            |update| self.adapter.update_if_active(update),
        );
        for cue in self.hud.tree.drain_cues() {
            if self.trace_cues {
                eprintln!("{} ({:?}, {:?})", cue.cue.0, cue.source_kind, cue.haptic);
            }
        }
        self.window.pre_present_notify();
        self.graphics.gpu.queue.present(frame);
        if suboptimal {
            self.resize();
        }
        Ok(())
    }
}

#[path = "../support/native_gamepad.rs"]
mod native_gamepad;
#[path = "../support/overlay_window.rs"]
mod overlay_window;
use overlay_window::OverlayWindowAdapter;
#[path = "../support/overlay_gpu.rs"]
mod overlay_gpu;
use overlay_gpu::OverlayGpu;
