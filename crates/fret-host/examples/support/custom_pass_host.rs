//! Shared native window + AccessKit + swapchain + gamepad host for examples that
//! interleave custom `wgpu` render passes with `WgpuUiRenderer`.
#![allow(dead_code)]

use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use accesskit_xplat::{Adapter, EventHandler, WindowEvent as AccessEvent};
use fret_a11y::{Accessibility, GraftTarget};
use fret_core::{
    InputEvent, InputResponse, NodeId, PointerButton, PointerId, UiTree, WakeDemand,
    input::PointerPhase, text::TextLayoutCache,
};
use fret_driver::surface::{DeviceErrorState, DeviceWakeSubscription};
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

#[path = "native_gamepad.rs"]
mod native_gamepad;
#[path = "overlay_window.rs"]
mod overlay_window;
use overlay_window::OverlayWindowAdapter;

pub(super) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const FRAME_INTERVAL: Duration = Duration::from_millis(16);

pub(super) struct WindowSpec {
    pub title: &'static str,
    pub size: [u32; 2],
    pub min_size: [u32; 2],
    pub validation_error: &'static str,
}

pub(super) trait CustomPassScene: Sized {
    type Gpu;

    fn spec(&self) -> WindowSpec;
    fn new_gpu(&self, adapter: &wgpu::Adapter, format: wgpu::TextureFormat) -> Result<Self::Gpu>;
    fn gpu_device(gpu: &Self::Gpu) -> &wgpu::Device;
    fn gpu_queue(gpu: &Self::Gpu) -> &wgpu::Queue;
    fn tree_mut(&mut self) -> &mut UiTree;
    fn a11y_parts(&mut self) -> (&UiTree, NodeId, &mut TextLayoutCache);
    fn dispatch(&mut self, event: InputEvent) -> Result<InputResponse>;
    fn accessibility_action(
        &mut self,
        a11y: &Accessibility,
        request: accesskit::ActionRequest,
    ) -> Result<()>;

    fn wake_demand(&self) -> WakeDemand {
        WakeDemand::ContinuousFrame
    }

    fn frame_monotonic_ns(&self) -> u64 {
        0
    }

    fn clamp_dt(&self, dt: Duration) -> Duration {
        dt
    }

    fn request_redraw_on_input(&self) -> bool {
        true
    }

    fn advance(&mut self, surface: UiSurface, dt: Duration) -> Result<()>;
    fn draw(
        &mut self,
        gpu: &mut Self::Gpu,
        target: &wgpu::Texture,
        surface: UiSurface,
    ) -> Result<()>;
    fn after_draw(&mut self) {}
}

pub(super) fn run<S: CustomPassScene>(build: impl FnOnce() -> Result<S>) -> Result<()> {
    let mut event_loop = EventLoop::new()?;
    let (sender, events) = mpsc::channel();
    let mut app = App {
        build: Some(build),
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

struct OverlayGpu<G> {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    gpu: G,
    errors: Arc<DeviceErrorState>,
    _wake: DeviceWakeSubscription,
}

impl<G> OverlayGpu<G> {
    fn create(
        window: &Arc<dyn Window>,
        proxy: EventLoopProxy,
        device_of: impl Fn(&G) -> &wgpu::Device,
        build: impl FnOnce(&wgpu::Adapter, wgpu::TextureFormat) -> Result<G>,
    ) -> Result<Self> {
        let instance = wgpu::Instance::default();
        let surface = instance.create_surface(Arc::clone(window))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        }))?;
        let size = window.surface_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or("no compatible overlay surface")?;
        if let Some(format) = surface
            .get_capabilities(&adapter)
            .formats
            .into_iter()
            .find(wgpu::TextureFormat::is_srgb)
        {
            config.format = format;
        }
        let gpu = build(&adapter, config.format)?;
        let device = device_of(&gpu);
        let errors = Arc::new(DeviceErrorState::default());
        errors.install(device);
        let wake = errors.attach(Arc::new(move |_, message, lost| {
            eprintln!("GPU: {message}");
            if lost {
                proxy.wake_up();
            }
        }));
        let limit = device.limits().max_texture_dimension_2d;
        config.width = config.width.min(limit);
        config.height = config.height.min(limit);
        surface.configure(device, &config);
        Ok(Self {
            surface,
            config,
            gpu,
            errors,
            _wake: wake,
        })
    }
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

struct App<S: CustomPassScene, F> {
    build: Option<F>,
    access: Arc<AccessHandler>,
    events: mpsc::Receiver<AccessEvent>,
    window: Option<HostedOverlay<S>>,
    error: Option<Box<dyn std::error::Error>>,
}

impl<S: CustomPassScene, F: FnOnce() -> Result<S>> App<S, F> {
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
                window.scene.accessibility_action(&window.a11y, request)
            }
        };
        if let Err(error) = result {
            self.stop(event_loop, error);
        } else {
            window.window.request_redraw();
        }
    }
}

impl<S: CustomPassScene, F: FnOnce() -> Result<S>> ApplicationHandler for App<S, F> {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.window.is_none()
            && let Some(build) = self.build.take()
        {
            match build()
                .and_then(|scene| HostedOverlay::new(event_loop, self.access.clone(), scene))
            {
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
            if let Some(input) = event.apply_to(window.scene.tree_mut(), NodeId::default())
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

struct HostedOverlay<S: CustomPassScene> {
    adapter: Adapter,
    window: Arc<dyn Window>,
    graphics: OverlayGpu<S::Gpu>,
    proxy: EventLoopProxy,
    scene: S,
    spec: WindowSpec,
    a11y: Accessibility,
    clock: Instant,
    present: PresentSchedule,
    overlay: OverlayWindowAdapter<Option<[f32; 2]>>,
}

impl<S: CustomPassScene> HostedOverlay<S> {
    fn new(event_loop: &dyn ActiveEventLoop, access: Arc<AccessHandler>, scene: S) -> Result<Self> {
        let spec = scene.spec();
        let window: Arc<dyn Window> = Arc::from(
            event_loop.create_window(
                WindowAttributes::default()
                    .with_title(spec.title)
                    .with_visible(false)
                    .with_surface_size(LogicalSize::new(spec.size[0], spec.size[1]))
                    .with_min_surface_size(LogicalSize::new(spec.min_size[0], spec.min_size[1])),
            )?,
        );
        let mut adapter = Adapter::with_combined_handler(window.window_handle()?.as_raw(), access);
        adapter.set_focus(window.has_focus());
        let proxy = event_loop.create_proxy();
        let graphics =
            OverlayGpu::create(&window, proxy.clone(), S::gpu_device, |adapter, format| {
                scene.new_gpu(adapter, format)
            })?;
        window.set_visible(true);
        window.request_redraw();
        Ok(Self {
            window,
            graphics,
            proxy,
            scene,
            spec,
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
            let device = S::gpu_device(&self.graphics.gpu);
            let limit = device.limits().max_texture_dimension_2d;
            self.graphics.config.width = size.width.min(limit);
            self.graphics.config.height = size.height.min(limit);
            self.graphics
                .surface
                .configure(device, &self.graphics.config);
        }
    }

    fn redraw_deadline(&self, now: Instant) -> Option<Instant> {
        if !self.overlay.drawable(self.window.as_ref()) {
            return None;
        }
        let deadline = self.present.deadline(
            self.clock,
            self.scene.frame_monotonic_ns(),
            self.scene.wake_demand(),
        )?;
        if now < deadline {
            Some(deadline)
        } else {
            self.window.request_redraw();
            None
        }
    }

    fn dispatch(&mut self, event: InputEvent) -> Result<InputResponse> {
        let response = self.scene.dispatch(event)?;
        if self.scene.request_redraw_on_input() {
            self.window.request_redraw();
        }
        Ok(response)
    }

    fn event(&mut self, event: WindowEvent) -> Result<()> {
        match event {
            WindowEvent::Occluded(occluded) => {
                self.overlay.visibility.set_occluded(occluded);
                self.present.occluded = occluded;
                if !occluded {
                    self.window.request_redraw();
                }
            }
            WindowEvent::SurfaceResized(_) => {
                self.resize();
                if self.scene.request_redraw_on_input() {
                    self.window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                self.overlay.input.cursor = None;
                self.resize();
                if self.scene.request_redraw_on_input() {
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
                let point = self.coordinates().logical([position.x, position.y]);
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
                let point = self.coordinates().logical([position.x, position.y]);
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
            let scene = &self.scene;
            self.graphics = OverlayGpu::create(
                &self.window,
                self.proxy.clone(),
                S::gpu_device,
                |adapter, format| scene.new_gpu(adapter, format),
            )?;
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
                if self.scene.request_redraw_on_input() {
                    self.window.request_redraw();
                }
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                self.present.timed_out(Instant::now());
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                self.overlay.visibility.set_occluded(true);
                self.present.occluded = true;
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err(self.spec.validation_error.into());
            }
        };
        let now = Instant::now();
        let dt = self
            .scene
            .clamp_dt(now.saturating_duration_since(std::mem::replace(&mut self.clock, now)));
        let surface = self.coordinates().surface();
        self.scene.advance(surface, dt)?;
        self.scene
            .draw(&mut self.graphics.gpu, &frame.texture, surface)?;
        let (tree, root, text) = self.scene.a11y_parts();
        self.a11y.update_if_active(
            tree,
            root,
            text,
            GraftTarget {
                tree_id: accesskit::TreeId::ROOT,
                scale: self.window.scale_factor(),
            },
            |update| self.adapter.update_if_active(update),
        );
        self.scene.after_draw();
        self.window.pre_present_notify();
        S::gpu_queue(&self.graphics.gpu).present(frame);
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
