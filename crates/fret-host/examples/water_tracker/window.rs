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

use super::{Result, SIZE, Tracker, capture::STEP, gpu::Gpu};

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
        let Some(live) = self.live.as_mut().filter(|live| !live.occluded) else {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        };
        let now = Instant::now();
        if now >= live.next_redraw {
            live.next_redraw = now + STEP;
            live.window.request_redraw();
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(live.next_redraw));
    }
}

struct Live {
    window: Arc<dyn Window>,
    graphics: OverlayGpu,
    tracker: Tracker,
    previous_frame: Instant,
    next_redraw: Instant,
    cursor: Option<[f32; 2]>,
    modifiers: Modifiers,
    occluded: bool,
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
        Ok(Self {
            window,
            graphics,
            tracker: Tracker::new()?,
            previous_frame: now,
            next_redraw: now,
            cursor: None,
            modifiers: Modifiers::default(),
            occluded: false,
        })
    }

    fn event(&mut self, event: WindowEvent, event_loop: &dyn ActiveEventLoop) -> Result<()> {
        match event {
            WindowEvent::RedrawRequested => self.redraw(event_loop)?,
            WindowEvent::SurfaceResized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.window.request_redraw()
            }
            WindowEvent::Occluded(occluded) => self.occluded = occluded,
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers,
            WindowEvent::Focused(focused) => {
                self.tracker.dispatch(InputEvent::WindowFocus(focused))?;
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
            }
            WindowEvent::PointerLeft {
                kind: PointerKind::Mouse,
                ..
            } => {
                self.cursor = None;
                self.tracker.dispatch(InputEvent::PointerLeave {
                    id: PointerId::Mouse,
                })?;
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
        let size = self.window.surface_size();
        if self.occluded || size.width == 0 || size.height == 0 {
            return Ok(());
        }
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
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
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
