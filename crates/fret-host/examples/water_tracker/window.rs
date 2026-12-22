use std::{sync::Arc, time::Instant};

use fret_core::{InputEvent, InputResponse, PointerButton, PointerId, input::PointerPhase};
use fret_host::session::{NativeKey, SurfaceCoordinates};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ButtonSource, Modifiers, MouseButton, PointerKind, PointerSource, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    window::{Window, WindowAttributes, WindowId},
};

use super::{Result, SIZE, Tracker, gpu::Gpu};

#[path = "../support/overlay_gpu.rs"]
mod overlay_gpu;
use overlay_gpu::OverlayGpu;

pub fn run() -> Result<()> {
    let mut event_loop = EventLoop::new()?;
    let mut app = App::default();
    event_loop
        .run_on_demand_ext()
        .ok_or("expected a native event loop")?
        .run_app_on_demand(&mut app)?;
    app.error.map_or(Ok(()), Err)
}

#[derive(Default)]
struct App {
    live: Option<Live>,
    error: Option<Box<dyn std::error::Error>>,
}

impl ApplicationHandler for App {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.live.is_none() {
            match Live::new(event_loop) {
                Ok(live) => self.live = Some(live),
                Err(error) => {
                    self.error = Some(error);
                    event_loop.exit();
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(live) = self.live.as_mut().filter(|live| live.window.id() == id) else {
            return;
        };
        if matches!(event, WindowEvent::CloseRequested | WindowEvent::Destroyed) {
            event_loop.exit();
        } else if let Err(error) = live.event(event, event_loop) {
            self.error = Some(error);
            event_loop.exit();
        }
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        let deadline = self.live.as_mut().and_then(|live| {
            live.request_due(Instant::now());
            live.next_redraw
        });
        event_loop.set_control_flow(deadline.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}

struct Live {
    #[cfg(target_os = "windows")]
    modal_redraw: fret_host::session::ModalRedraw,
    window: Arc<dyn Window>,
    graphics: OverlayGpu,
    tracker: Tracker,
    previous_frame: Instant,
    epoch: Instant,
    next_redraw: Option<Instant>,
    cursor: Option<[f32; 2]>,
    modifiers: Modifiers,
    occluded: bool,
}

fn prefers_reduced_motion() -> bool {
    if let Ok(value) = std::env::var("FRET_REDUCED_MOTION") {
        return matches!(value.as_str(), "1" | "true");
    }
    #[cfg(target_os = "windows")]
    return windows_registry::CURRENT_USER
        .open(r"Control Panel\Desktop\WindowMetrics")
        .and_then(|key| key.get_string("MinAnimate"))
        .is_ok_and(|enabled| enabled == "0");
    #[cfg(target_os = "macos")]
    return objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    false
}

impl Live {
    fn new(event_loop: &dyn ActiveEventLoop) -> Result<Self> {
        let size = LogicalSize::new(SIZE[0], SIZE[1]);
        let window: Arc<dyn Window> = Arc::from(
            event_loop.create_window(
                WindowAttributes::default()
                    .with_title("Pixel Art Water Tracker")
                    .with_surface_size(size)
                    .with_min_surface_size(size),
            )?,
        );
        let graphics = OverlayGpu::create(&window, event_loop.create_proxy(), Gpu::new)?;
        let now = Instant::now();
        window.request_redraw();
        let mut tracker = Tracker::new()?;
        tracker.tree.set_reduced_motion(prefers_reduced_motion());
        Ok(Self {
            #[cfg(target_os = "windows")]
            modal_redraw: Default::default(),
            window,
            graphics,
            tracker,
            previous_frame: now,
            epoch: now,
            next_redraw: None,
            cursor: None,
            modifiers: Modifiers::default(),
            occluded: false,
        })
    }

    fn schedule(&mut self, deadline: Option<Instant>) {
        self.next_redraw = deadline;
        #[cfg(target_os = "windows")]
        self.modal_redraw.schedule(&self.window, deadline);
    }

    fn request_due(&mut self, now: Instant) {
        if self.next_redraw.is_some_and(|at| at <= now) {
            self.schedule(None);
            self.window.request_redraw();
        }
    }

    fn event(&mut self, event: WindowEvent, event_loop: &dyn ActiveEventLoop) -> Result<()> {
        match event {
            WindowEvent::RedrawRequested => self.redraw(event_loop)?,
            WindowEvent::Moved(position) => {
                let now = Instant::now();
                self.tracker.on_window_moved(
                    [position.x, position.y],
                    self.window.scale_factor() as f32,
                    now,
                );
                self.request_due(now);
            }
            WindowEvent::SurfaceResized(size) if size.width == 0 || size.height == 0 => {
                self.schedule(None)
            }
            WindowEvent::SurfaceResized(_) | WindowEvent::ScaleFactorChanged { .. }
                if !self.occluded =>
            {
                self.window.request_redraw();
            }
            WindowEvent::Occluded(occluded) => {
                self.occluded = occluded;
                self.schedule(None);
                if !occluded {
                    self.window.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers,
            WindowEvent::Focused(focused) => {
                if focused {
                    self.tracker
                        .tree
                        .set_reduced_motion(prefers_reduced_motion());
                }
                self.tracker.dispatch(InputEvent::WindowFocus(focused))?;
                if !self.occluded && self.next_redraw.is_none() {
                    self.window.request_redraw();
                }
            }
            WindowEvent::PointerMoved {
                position,
                source: PointerSource::Mouse,
                ..
            } => {
                let point = self.logical_point(position.x, position.y);
                let previous = self.cursor.replace(point).unwrap_or(point);
                let delta = [point[0] - previous[0], point[1] - previous[1]];
                self.tracker
                    .dispatch(PointerPhase::Move(delta).at(PointerId::Mouse, point))?;
                if !self.occluded && self.tracker.tree.reduced_motion() {
                    self.window.request_redraw();
                }
            }
            WindowEvent::PointerLeft {
                kind: PointerKind::Mouse,
                ..
            } => {
                self.cursor = None;
                self.tracker.dispatch(InputEvent::PointerLeave {
                    id: PointerId::Mouse,
                })?;
                if !self.occluded && self.tracker.tree.reduced_motion() {
                    self.window.request_redraw();
                }
            }
            WindowEvent::PointerButton {
                state,
                position,
                button: ButtonSource::Mouse(MouseButton::Left),
                ..
            } => {
                let point = self.logical_point(position.x, position.y);
                self.cursor = Some(point);
                let phase = if state.is_pressed() {
                    PointerPhase::Down(PointerButton::Primary)
                } else {
                    PointerPhase::Up(PointerButton::Primary)
                };
                self.tracker.dispatch(phase.at(PointerId::Mouse, point))?;
                if !self.occluded && self.tracker.tree.reduced_motion() {
                    self.window.request_redraw();
                }
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                let mut error = None;
                NativeKey::from_winit(&event, self.modifiers, is_synthetic).dispatch(|input| {
                    match self.tracker.dispatch(input) {
                        Ok(response) => response,
                        Err(failure) => {
                            error = Some(failure);
                            InputResponse::default()
                        }
                    }
                });
                if let Some(error) = error {
                    return Err(error);
                }
                if !self.occluded && self.tracker.tree.reduced_motion() {
                    self.window.request_redraw();
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn logical_point(&self, x: f64, y: f64) -> [f32; 2] {
        let dpi = self.window.scale_factor();
        [(x / dpi) as f32, (y / dpi) as f32]
    }

    fn redraw(&mut self, event_loop: &dyn ActiveEventLoop) -> Result<()> {
        self.schedule(None);
        let size = self.window.surface_size();
        if self.occluded
            || size.width == 0
            || size.height == 0
            || self.window.is_minimized() == Some(true)
        {
            return Ok(());
        }
        let started = Instant::now();
        // Stay on the 60 Hz grid even when a modal wake arrives after its grace interval.
        let next = self.epoch
            + fret_host::driver_core::PollPace::default().next_wake_deadline(started - self.epoch);
        if self.graphics.errors.needs_recovery() {
            self.graphics = OverlayGpu::create(&self.window, event_loop.create_proxy(), Gpu::new)?;
        }
        let limit = self.graphics.gpu.device.limits().max_texture_dimension_2d;
        let physical = [size.width.min(limit), size.height.min(limit)];
        if physical != [self.graphics.config.width, self.graphics.config.height] {
            self.configure(physical);
        }
        let (frame, suboptimal) = match self.graphics.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => (frame, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => (frame, true),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.configure(physical);
                self.schedule(Some(next));
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                self.schedule(Some(next));
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                // A backend can report occlusion without a matching winit event.
                // Retry on the outer loop only, with no modal animation wake.
                self.next_redraw = Some(Instant::now() + std::time::Duration::from_millis(100));
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("water tracker surface validation failed".into());
            }
        };
        let now = Instant::now();
        let dt = now.saturating_duration_since(std::mem::replace(&mut self.previous_frame, now));
        let surface = SurfaceCoordinates::new(physical, self.window.scale_factor(), 1.0).surface();
        self.tracker.frame(surface, dt)?;
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("water_tracker.window_view"),
            ..Default::default()
        });
        self.graphics.gpu.draw(&self.tracker, &view, surface)?;
        self.window.pre_present_notify();
        self.graphics.gpu.queue.present(frame);
        if suboptimal {
            self.configure(physical);
        }
        self.schedule(next_deadline(self.tracker.tree.reduced_motion(), next));
        Ok(())
    }

    fn configure(&mut self, [width, height]: [u32; 2]) {
        self.graphics.config.width = width;
        self.graphics.config.height = height;
        self.graphics
            .surface
            .configure(&self.graphics.gpu.device, &self.graphics.config);
    }
}

pub(super) fn next_deadline(reduced_motion: bool, next: Instant) -> Option<Instant> {
    (!reduced_motion).then_some(next)
}
