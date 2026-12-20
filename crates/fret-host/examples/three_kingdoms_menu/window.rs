//! Native Plan 17a `winit 0.31-beta.4` + `accesskit_xplat` window host AND
//! headless Metal/Vulkan visual capture runner for `three_kingdoms_menu`.

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use accesskit_xplat::{Adapter, EventHandler, WindowEvent as AccessEvent};
use fret_a11y::{Accessibility, GraftTarget};
use fret_core::{
    InputEvent, InputResponse, NodeId, PointerButton, PointerId, WakeDemand, input::PointerPhase,
};
use fret_host::session::{NativeKey, SurfaceCoordinates};
use fret_render::UiSurface;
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
    state::{Result, SIZE, Showcase},
};

pub fn capture_headless_suite(out_dir: &Path) -> Result<()> {
    capture_suite(out_dir, SIZE, false)
}

pub fn capture_ux(out_dir: &Path) -> Result<()> {
    capture_suite(out_dir, [960, 540], true)
}

fn capture_suite(out_dir: &Path, size: [u32; 2], compact: bool) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))?;
    let mut app = Showcase::new()?;
    let mut gpu = Gpu::new(&adapter, wgpu::TextureFormat::Rgba8UnormSrgb, &app)?;

    let surface = UiSurface::Offscreen {
        width: size[0] as f32,
        height: size[1] as f32,
        scale_factor: 1.0,
    };

    let mut snap = |app: &mut Showcase, name: &str| -> Result<()> {
        app.advance(surface, Duration::from_millis(16))?;
        let path = out_dir.join(name);
        gpu.render_to_png(app, size, 1.0, &path)?;
        eprintln!(
            "Captured {} ({})",
            path.display(),
            frame_summary(gpu.frame_stats())
        );
        Ok(())
    };

    if compact {
        app.enter_main_menu_settled();
        snap(&mut app, "three-kingdoms-menu.png")?;
        app.open_subscreen(0);
        return snap(&mut app, "three-kingdoms-equipment.png");
    }

    // 1. Overworld map
    app.enter_overworld();
    snap(&mut app, "01_overworld.png")?;

    // 2. Opening F2 windup + callout
    app.start_opening();
    for _ in 0..16 {
        app.advance(surface, Duration::from_millis(16))?;
    }
    snap(&mut app, "02_opening_f2_windup.png")?;

    // 3. Opening F4 glass shatter impact!
    for _ in 0..12 {
        app.advance(surface, Duration::from_millis(16))?;
    }
    snap(&mut app, "03_opening_f4_shatter.png")?;

    // 4. Settled P5R v5 Main Menu — Zhao Yun [01 兵装]
    app.enter_main_menu_settled();
    snap(&mut app, "04_main_menu_zhao_yun.png")?;

    // 5. Settled P5R v5 Main Menu — Zhao Yun [02 战法]
    app.select_menu(1);
    for _ in 0..24 {
        app.advance(surface, Duration::from_millis(16))?;
    }
    snap(&mut app, "05_main_menu_sel2_skills.png")?;

    // 6. Hero switch — Lu Bu Main Menu
    app.select_hero(1);
    for _ in 0..24 {
        app.advance(surface, Duration::from_millis(16))?;
    }
    snap(&mut app, "06_main_menu_lu_bu.png")?;

    // 7. Sub-screen 01 兵装 (Zhao Yun)
    app.select_hero(0);
    for _ in 0..20 {
        app.advance(surface, Duration::from_millis(16))?;
    }
    app.open_subscreen(0);
    snap(&mut app, "07_subscreen_equipment.png")?;

    // 8. Sub-screen 02 战法 + live slash burst
    app.open_subscreen(1);
    app.skill_burst_t = 0.42;
    snap(&mut app, "08_subscreen_skills_burst.png")?;

    // 9. Sub-screen 04 武将 (Zhuge Liang dossier)
    app.select_hero(2);
    app.open_subscreen(3);
    snap(&mut app, "09_subscreen_status_zhuge.png")?;

    Ok(())
}

/// Captures a deterministic real-time GPU animation reel (numbered PNGs + `delays.txt`)
/// directly from Fret's Metal/Vulkan renderer for assembling crisp README showcase GIFs.
pub fn capture_headless_reel(out_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))?;
    let mut app = Showcase::new()?;
    let mut gpu = Gpu::new(&adapter, wgpu::TextureFormat::Rgba8UnormSrgb, &app)?;

    let surface = UiSurface::Offscreen {
        width: SIZE[0] as f32,
        height: SIZE[1] as f32,
        scale_factor: 1.0,
    };

    let mut frame_idx = 0usize;
    let mut delays = String::new();
    let mut record = |app: &mut Showcase, dt_ms: u64, delay_ms: u64| -> Result<()> {
        app.advance(surface, Duration::from_millis(dt_ms))?;
        let name = format!("f{:03}.png", frame_idx);
        let path = out_dir.join(&name);
        gpu.render_to_png(app, SIZE, 1.0, &path)?;
        delays.push_str(&format!("{name} {delay_ms}\n"));
        frame_idx += 1;
        Ok(())
    };

    // Beat 1: Overworld tactical map pulsing beacon (6 frames)
    app.enter_overworld();
    for _ in 0..6 {
        record(&mut app, 64, 70)?;
    }

    // Beat 2: Zhao Yun 4-frame P5R opening (curtain -> windup -> lunge -> glass shatter -> menu slide-in)
    app.start_opening();
    for i in 0..28 {
        let delay = if (16..=20).contains(&i) { 75 } else { 55 };
        record(&mut app, 32, delay)?;
    }
    // Brief settle hold on Main Menu [01 兵装]
    for _ in 0..8 {
        record(&mut app, 48, 80)?;
    }

    // Beat 3: Spring-overshoot menu switch [01 兵装] -> [02 战法]
    app.select_menu(1);
    for i in 0..12 {
        record(&mut app, 32, if i < 6 { 50 } else { 85 })?;
    }

    // Beat 4: Hero swap Zhao Yun -> Lu Bu
    app.select_hero(1);
    for i in 0..10 {
        record(&mut app, 32, if i < 5 { 55 } else { 95 })?;
    }

    // Beat 5: Enter Equipment (Zhao Yun) -> Skills Burst -> Status (Zhuge Liang)
    app.select_hero(0);
    for _ in 0..6 {
        app.advance(surface, Duration::from_millis(32))?;
    }
    app.open_subscreen(0);
    for _ in 0..6 {
        record(&mut app, 48, 120)?;
    }
    app.open_subscreen(1);
    app.skill_burst_t = 0.05;
    for i in 0..10 {
        record(&mut app, 40, if i < 6 { 55 } else { 95 })?;
    }
    app.select_hero(2);
    app.open_subscreen(3);
    for _ in 0..8 {
        record(&mut app, 48, 130)?;
    }

    std::fs::write(out_dir.join("delays.txt"), delays)?;
    eprintln!(
        "Captured {} reel frames to {} (last frame: {})",
        frame_idx,
        out_dir.display(),
        frame_summary(gpu.frame_stats()),
    );
    Ok(())
}

fn frame_summary(stats: fret_wgpu::FrameStats) -> String {
    format!(
        "UI: {} viewport pixels, {} shaded pixels, {:.2}× overdraw, {} pass pixels, {} estimated peak VRAM bytes",
        stats.viewport_pixels,
        stats.estimated_shaded_pixels,
        stats.estimated_overdraw(),
        stats.pass_pixel_traffic,
        stats.peak_vram_estimate_bytes,
    )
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
    window: Option<MenuWindow>,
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
                window.app.accessibility_action(&window.a11y, request)
            }
        };
        if let Err(error) = result {
            self.stop(event_loop, error);
        } else {
            window.window.request_redraw();
        }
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

impl ApplicationHandler for App {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.window.is_none() {
            match MenuWindow::new(event_loop, self.access.clone()) {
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
            if let Some(input) = event.apply_to(&mut window.app.tree, NodeId::default())
                && window.window.has_focus()
                && let Err(error) = window.dispatch(input)
            {
                self.stop(event_loop, error);
                return;
            }
        }
        let now = Instant::now();
        let deadline = window
            .redraw_deadline(now)
            .into_iter()
            .chain(window.overlay.gamepads.poll_deadline(now))
            .min();
        event_loop.set_control_flow(deadline.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}

const FRAME_INTERVAL: Duration = Duration::from_millis(16);

#[derive(Default)]
struct PresentSchedule {
    occluded: bool,
    retry_at: Option<Instant>,
}

impl PresentSchedule {
    fn timed_out(&mut self, now: Instant) {
        self.retry_at = Some(now + FRAME_INTERVAL);
    }

    fn presented(&mut self) {
        self.occluded = false;
        self.retry_at = None;
    }

    fn deadline(&self, clock: Instant, frame_ns: u64, wake: WakeDemand) -> Option<Instant> {
        if self.occluded {
            return None;
        }
        if let Some(retry) = self.retry_at {
            return Some(retry);
        }
        match wake {
            WakeDemand::Parked => None,
            WakeDemand::ContinuousFrame => Some(clock + FRAME_INTERVAL),
            WakeDemand::OneShotDeadline { deadline_ns } => {
                Some(clock + Duration::from_nanos(deadline_ns.saturating_sub(frame_ns)))
            }
        }
    }
}

struct MenuWindow {
    adapter: Adapter,
    window: Arc<dyn Window>,
    graphics: OverlayGpu,
    proxy: winit::event_loop::EventLoopProxy,
    app: Showcase,
    a11y: Accessibility,
    clock: Instant,
    present: PresentSchedule,
    overlay: OverlayWindowAdapter<Option<[f32; 2]>>,
}

impl MenuWindow {
    fn new(event_loop: &dyn ActiveEventLoop, access: Arc<AccessHandler>) -> Result<Self> {
        let window: Arc<dyn Window> = Arc::from(
            event_loop.create_window(
                WindowAttributes::default()
                    .with_title("三国志 · 军议 — Fret P5R Showcase")
                    .with_visible(false)
                    .with_surface_size(LogicalSize::new(SIZE[0], SIZE[1]))
                    .with_min_surface_size(LogicalSize::new(960, 540)),
            )?,
        );
        let mut adapter = Adapter::with_combined_handler(window.window_handle()?.as_raw(), access);
        adapter.set_focus(window.has_focus());
        let app = Showcase::new()?;
        let proxy = event_loop.create_proxy();
        let graphics = OverlayGpu::create(&window, proxy.clone(), |adapter, format| {
            Gpu::new(adapter, format, &app)
        })?;
        window.set_visible(true);
        window.request_redraw();
        Ok(Self {
            window,
            graphics,
            proxy,
            app,
            adapter,
            a11y: Accessibility::default(),
            clock: Instant::now(),
            present: PresentSchedule::default(),
            overlay: OverlayWindowAdapter::new(),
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

    fn redraw_deadline(&self, now: Instant) -> Option<Instant> {
        let size = self.window.surface_size();
        if size.width == 0 || size.height == 0 || self.window.is_minimized() == Some(true) {
            return None;
        }
        let deadline = self.present.deadline(
            self.clock,
            self.app.tree.frame_monotonic_ns(),
            self.app.wake_demand(),
        )?;
        if now < deadline {
            Some(deadline)
        } else {
            self.window.request_redraw();
            None
        }
    }

    fn dispatch(&mut self, event: InputEvent) -> Result<InputResponse> {
        let response = self.app.dispatch(event)?;
        self.window.request_redraw();
        Ok(response)
    }

    fn event(&mut self, event: WindowEvent) -> Result<()> {
        match event {
            WindowEvent::SurfaceResized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.resize();
                self.window.request_redraw();
            }
            WindowEvent::Occluded(occluded) => {
                self.present.occluded = occluded;
                if !occluded {
                    self.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.redraw()?,
            WindowEvent::ModifiersChanged(modifiers) => self.overlay.input.modifiers = modifiers,
            WindowEvent::Focused(focused) => {
                self.overlay.focus(focused);
                self.dispatch(InputEvent::WindowFocus(focused))?;
            }
            WindowEvent::PointerMoved {
                position,
                source: PointerSource::Mouse,
                ..
            } => {
                let dpi = self.window.scale_factor();
                let point = [
                    position.x as f32 / dpi as f32,
                    position.y as f32 / dpi as f32,
                ];
                let previous = self.overlay.input.cursor.replace(point).unwrap_or(point);
                let delta = [point[0] - previous[0], point[1] - previous[1]];
                self.dispatch(PointerPhase::Move(delta).at(PointerId::Mouse, point))?;
            }
            WindowEvent::PointerLeft {
                kind: PointerKind::Mouse,
                ..
            } => {
                self.overlay.input.cursor = None;
                self.dispatch(InputEvent::PointerLeave {
                    id: PointerId::Mouse,
                })?;
            }
            WindowEvent::PointerButton {
                state,
                position,
                button: ButtonSource::Mouse(MouseButton::Left),
                ..
            } => {
                let dpi = self.window.scale_factor() as f32;
                let point = [position.x as f32 / dpi, position.y as f32 / dpi];
                self.overlay.input.cursor = Some(point);
                let phase = if state.is_pressed() {
                    PointerPhase::Down(PointerButton::Primary)
                } else {
                    PointerPhase::Up(PointerButton::Primary)
                };
                self.dispatch(phase.at(PointerId::Mouse, point))?;
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                let mut error = None;
                NativeKey::from_winit(&event, self.overlay.input.modifiers, is_synthetic).dispatch(
                    |event| match self.dispatch(event) {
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
                    Gpu::new(adapter, format, &self.app)
                })?;
        }
        let size = self.window.surface_size();
        if size.width == 0 || size.height == 0 || self.window.is_minimized() == Some(true) {
            return Ok(());
        }
        let (frame, suboptimal) = match self.graphics.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => (frame, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => (frame, true),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.resize();
                self.window.request_redraw();
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                self.present.timed_out(Instant::now());
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                self.present.occluded = true;
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("invalid Three Kingdoms surface".into());
            }
        };
        let now = Instant::now();
        let dt = now.saturating_duration_since(std::mem::replace(&mut self.clock, now));
        let surface = self.coordinates().surface();
        self.app.advance(surface, dt)?;
        self.graphics.gpu.draw(
            &self.app,
            &frame.texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("fret.three_kingdoms_menu.surface_view"),
                ..Default::default()
            }),
            surface,
        )?;
        self.a11y.update_if_active(
            &self.app.tree,
            self.app.root(),
            &mut self.app.text,
            GraftTarget {
                tree_id: accesskit::TreeId::ROOT,
                scale: self.window.scale_factor(),
            },
            |update| self.adapter.update_if_active(update),
        );
        self.window.pre_present_notify();
        self.graphics.gpu.queue.present(frame);
        self.present.presented();
        if suboptimal {
            self.resize();
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn parked_window_retries_a_timed_out_present_and_parks_after_success() {
    let clock = Instant::now();
    let mut present = PresentSchedule::default();
    assert_eq!(present.deadline(clock, 0, WakeDemand::Parked), None);

    let timeout = clock + Duration::from_secs(1);
    present.timed_out(timeout);
    let retry = timeout + FRAME_INTERVAL;
    assert_eq!(present.deadline(clock, 0, WakeDemand::Parked), Some(retry));
    assert_eq!(
        present.deadline(clock, 0, WakeDemand::ContinuousFrame),
        Some(retry)
    );

    present.occluded = true;
    assert_eq!(present.deadline(clock, 0, WakeDemand::Parked), None);
    present.occluded = false;
    assert_eq!(present.deadline(clock, 0, WakeDemand::Parked), Some(retry));
    present.timed_out(retry);
    assert_eq!(
        present.deadline(clock, 0, WakeDemand::Parked),
        Some(retry + FRAME_INTERVAL)
    );

    present.presented();
    assert_eq!(present.deadline(retry, 0, WakeDemand::Parked), None);
}
