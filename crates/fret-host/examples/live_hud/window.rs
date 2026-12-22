use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use fret_core::input::PointerPhase;
use fret_core::{
    ImeQuery, InputEvent, Modifiers, NodeId, PointerButton, PointerId, UiTree, WakeDemand,
};
use fret_driver::native::ImeWindowAdapter;
use fret_host::session::{
    ClipboardService, NativeKey, SurfaceCoordinates, native_ime_window_event,
};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{
    ButtonSource, Ime, MouseButton, MouseScrollDelta, PointerKind, PointerSource, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{
    ImeCapabilities, ImeEnableRequest, ImeRequest, ImeRequestData, Window, WindowAttributes,
    WindowId,
};

use super::gpu::{Gpu, ShaderChange, adapter};
use super::{Live, Result};

#[path = "../support/native_gamepad.rs"]
mod native_gamepad;
#[path = "../support/overlay_window.rs"]
mod overlay_window;
use overlay_window::OverlayWindowAdapter;

pub(super) fn run(root: PathBuf) -> Result<()> {
    let mut event_loop = EventLoop::new()?;
    let mut app = App {
        root,
        proxy: event_loop.create_proxy(),
        state: None,
        startup_error: None,
    };
    event_loop
        .run_on_demand_ext()
        .ok_or("this example requires an on-demand event loop")?
        .run_app_on_demand(&mut app)?;
    app.startup_error.map_or(Ok(()), Err)
}

struct App {
    root: PathBuf,
    proxy: EventLoopProxy,
    state: Option<Windowed>,
    startup_error: Option<Box<dyn std::error::Error>>,
}

struct Windowed {
    window: Arc<dyn Window>,
    proxy: EventLoopProxy,
    instance: wgpu::Instance,
    surface: Option<wgpu::Surface<'static>>,
    config: wgpu::SurfaceConfiguration,
    coordinates: SurfaceCoordinates,
    inner_size: PhysicalSize<u32>,
    ime: ImeWindowAdapter,
    live: Live,
    clipboard: ClipboardService,
    overlay: OverlayWindowAdapter<Option<PhysicalPosition<f64>>>,
}

impl ApplicationHandler for App {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.state.is_none() {
            match Windowed::new(event_loop, &self.root, self.proxy.clone()) {
                Ok(state) => self.state = Some(state),
                Err(error) => {
                    self.startup_error = Some(error);
                    event_loop.exit();
                }
            }
        }
    }

    fn proxy_wake_up(&mut self, _event_loop: &dyn ActiveEventLoop) {
        if let Some(state) = &mut self.state {
            if state.live.gpu.errors.is_lost() {
                state.window.request_redraw();
                return;
            }
            match state.live.reload() {
                Ok(Some(reload)) => {
                    let shader = match reload.shader {
                        Some(ShaderChange::Parameters) => " (updated shader parameters)",
                        Some(ShaderChange::Pipeline) => " (compiled shader pipeline)",
                        None => "",
                    };
                    eprintln!(
                        "HUD reload committed in {:.2} ms{shader}",
                        reload.elapsed.as_secs_f64() * 1000.0
                    );
                    state.window.set_title(&state.live.window_title());
                    state.window.request_redraw();
                }
                Ok(None) => {}
                Err(error) => {
                    state.window.set_title(&state.live.window_title());
                    eprintln!("HUD edit rejected ({error})");
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(state) = self.state.as_mut().filter(|state| state.window.id() == id) else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::SurfaceResized(size) => state.resize(size),
            WindowEvent::ScaleFactorChanged {
                scale_factor,
                mut surface_size_writer,
            } => {
                let limit = (!state.window.is_maximized()
                    && state.window.fullscreen().is_none()
                    && state.window.is_minimized() != Some(true))
                .then(|| state.texture_limit());
                if let Some(size) =
                    state
                        .coordinates
                        .change_dpi(scale_factor, state.inner_size, limit)
                {
                    let _ = surface_size_writer.request_surface_size(size);
                }
                state.window.request_redraw();
            }
            WindowEvent::Occluded(occluded) => {
                state.overlay.visibility.set_occluded(occluded);
                if !occluded {
                    state.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                if state.live.gpu.errors.is_lost() {
                    if let Err(error) = state.recover_gpu() {
                        self.startup_error = Some(error);
                        event_loop.exit();
                    }
                } else if let Err(error) = state.redraw() {
                    eprintln!("HUD frame failed ({error})");
                }
            }
            WindowEvent::Focused(focused) => {
                state.overlay.focus(focused);
                if !focused {
                    state.sync_ime(false);
                }
                state.dispatch(InputEvent::WindowFocus(focused));
            }
            WindowEvent::PointerMoved {
                position,
                source: PointerSource::Mouse,
                ..
            } => {
                let previous = state
                    .overlay
                    .input
                    .cursor
                    .replace(position)
                    .unwrap_or(position);
                let delta = state.logical(PhysicalPosition::new(
                    position.x - previous.x,
                    position.y - previous.y,
                ));
                state.pointer(PointerPhase::Move(delta));
            }
            WindowEvent::PointerLeft {
                kind: PointerKind::Mouse,
                ..
            } => {
                state.overlay.input.cursor = None;
                if state
                    .live
                    .hud
                    .tree
                    .pointer_capture(PointerId::Mouse)
                    .is_none()
                {
                    state.dispatch(
                        PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, [-f32::MAX; 2]),
                    );
                }
            }
            WindowEvent::PointerButton {
                state: press,
                button: ButtonSource::Mouse(button),
                position,
                ..
            } => {
                state.overlay.input.cursor = Some(position);
                let button = match button {
                    MouseButton::Left => PointerButton::Primary,
                    MouseButton::Right => PointerButton::Secondary,
                    MouseButton::Middle => PointerButton::Middle,
                    MouseButton::Back => PointerButton::Back,
                    MouseButton::Forward => PointerButton::Forward,
                    other => PointerButton::Other(u16::from(other as u8) + 1),
                };
                let phase = if press.is_pressed() {
                    PointerPhase::Down(button)
                } else {
                    PointerPhase::Up(button)
                };
                state.pointer(phase);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let delta = match delta {
                    MouseScrollDelta::LineDelta(x, y) => [-x * 24.0, -y * 24.0],
                    MouseScrollDelta::PixelDelta(position) => {
                        state.logical(PhysicalPosition::new(-position.x, -position.y))
                    }
                    _ => return,
                };
                let keys = state.overlay.input.modifiers.state();
                state.pointer(PointerPhase::Wheel(
                    delta,
                    Modifiers {
                        shift: keys.shift_key(),
                        ctrl: keys.control_key(),
                        alt: keys.alt_key(),
                        meta: keys.meta_key(),
                        ..Default::default()
                    },
                ));
            }
            WindowEvent::ModifiersChanged(modifiers) => state.overlay.input.modifiers = modifiers,
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                let key = NativeKey::from_winit(&event, state.overlay.input.modifiers, false);
                match state
                    .live
                    .hud
                    .key(key, Instant::now(), Some(&mut state.clipboard))
                {
                    Ok(response)
                        if !response.consumed
                            && event.state.is_pressed()
                            && !event.repeat
                            && event.logical_key == Key::Named(NamedKey::Escape)
                            && state.live.hud.can_quit_on_escape() =>
                    {
                        event_loop.exit()
                    }
                    Ok(_) => state.window.request_redraw(),
                    Err(error) => eprintln!("HUD input failed ({error})"),
                }
            }
            WindowEvent::Ime(event) => {
                if !state.window.has_focus() {
                    return;
                }
                let query = state.live.hud.ime_query();
                if let Some(input) =
                    ime_input(&mut state.ime, &state.live.hud.tree, query.as_ref(), event)
                {
                    state.dispatch(input);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        let Some(state) = &mut self.state else { return };
        let mut gamepad_events = Vec::new();
        state
            .overlay
            .gamepads
            .poll(|event| gamepad_events.push(event));
        for event in gamepad_events {
            if let Some(input) = event.apply_to(&mut state.live.hud.tree, NodeId::default())
                && state.window.has_focus()
            {
                state.dispatch(input);
            }
        }
        let now = Instant::now();
        if state.ime.retry().is_some_and(|time| time <= now) {
            state.sync_ime(state.window.has_focus());
        }
        if state.ime.finish_event_batch() {
            state.window.request_redraw();
        }
        let deadline = state.redraw_deadline(now);
        let deadline = deadline
            .into_iter()
            .chain(state.ime.retry())
            .chain(state.overlay.gamepads.poll_deadline(now))
            .min();
        event_loop.set_control_flow(deadline.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}

impl Windowed {
    fn new(event_loop: &dyn ActiveEventLoop, root: &Path, proxy: EventLoopProxy) -> Result<Self> {
        let window: Arc<dyn Window> = Arc::from(
            event_loop.create_window(
                WindowAttributes::default()
                    .with_title("Fret | Field operations")
                    .with_surface_size(LogicalSize::new(800.0, 550.0))
                    .with_min_surface_size(LogicalSize::new(576.0, 464.0)),
            )?,
        );
        let instance = wgpu::Instance::default();
        let surface = instance.create_surface(window.clone())?;
        let adapter = adapter(&instance, Some(&surface))?;
        let size = window.surface_size();
        let mut config = surface_config(&surface, &adapter, size)?;
        let mut gpu = Gpu::new(&adapter, config.format)?;
        let limit = gpu.device.limits().max_texture_dimension_2d;
        let [width, height] = renderable_size(size, limit);
        config.width = width.max(1);
        config.height = height.max(1);
        surface.configure(&gpu.device, &config);
        gpu.observe_loss(wake_loop(proxy.clone()));
        let live = Live::new(gpu, root, wake_loop(proxy.clone()))?;
        window.set_title(&live.window_title());
        window.request_redraw();
        let coordinates = SurfaceCoordinates::new([width, height], window.scale_factor(), 1.0);
        Ok(Self {
            window,
            proxy,
            instance,
            surface: Some(surface),
            config,
            coordinates,
            inner_size: size,
            ime: Default::default(),
            live,
            clipboard: ClipboardService::default(),
            overlay: OverlayWindowAdapter::new(),
        })
    }

    fn redraw_deadline(&self, now: Instant) -> Option<Instant> {
        if !self.overlay.drawable(self.window.as_ref())
            || self.coordinates.pixels.contains(&0)
            || self.window.is_minimized() == Some(true)
        {
            return None;
        }
        match self.live.hud.wake_demand() {
            WakeDemand::Parked => {}
            WakeDemand::ContinuousFrame => self.window.request_redraw(),
            WakeDemand::OneShotDeadline { deadline_ns } => {
                let deadline = self.live.hud.wake_instant(deadline_ns)?;
                if deadline > now {
                    return Some(deadline);
                }
                self.window.request_redraw();
            }
        }
        None
    }

    fn recover_gpu(&mut self) -> Result<()> {
        self.surface = None;
        let instance = wgpu::Instance::default();
        let surface = instance.create_surface(self.window.clone())?;
        let adapter = adapter(&instance, Some(&surface))?;
        let size = self.window.surface_size();
        let mut config = surface_config(&surface, &adapter, size)?;
        let mut gpu = self.live.gpu.rebuild(&adapter, config.format)?;
        gpu.observe_loss(wake_loop(self.proxy.clone()));
        let pixels @ [width, height] =
            renderable_size(size, gpu.device.limits().max_texture_dimension_2d);
        config.width = width.max(1);
        config.height = height.max(1);
        surface.configure(&gpu.device, &config);
        self.instance = instance;
        self.config = config;
        self.surface = Some(surface);
        self.live.gpu = gpu;
        let (material, glow) = self.live.gpu.active_material();
        self.live.hud.set_material(material, glow);
        self.window.set_title(&self.live.window_title());
        self.inner_size = size;
        self.coordinates.pixels = pixels;
        self.window.request_redraw();
        self.proxy.wake_up();
        Ok(())
    }

    fn logical(&self, position: PhysicalPosition<f64>) -> [f32; 2] {
        self.coordinates.logical([position.x, position.y])
    }

    fn pointer(&mut self, phase: PointerPhase) {
        if let Some(position) = self.overlay.input.cursor {
            self.dispatch(phase.at(PointerId::Mouse, self.logical(position)));
        } else if matches!(phase, PointerPhase::Up(_)) {
            self.dispatch(InputEvent::PointerCancel {
                id: PointerId::Mouse,
            });
        }
    }

    fn dispatch(&mut self, event: InputEvent) {
        if let Err(error) =
            self.live
                .hud
                .dispatch_with_clipboard(event, Instant::now(), Some(&mut self.clipboard))
        {
            eprintln!("HUD input failed ({error})");
        }
        self.window.request_redraw();
    }

    fn texture_limit(&self) -> u32 {
        self.live.gpu.device.limits().max_texture_dimension_2d
    }

    fn resize(&mut self, size: PhysicalSize<u32>) {
        self.inner_size = size;
        let [width, height] = renderable_size(size, self.texture_limit());
        self.coordinates.pixels = [width, height];
        if width > 0
            && height > 0
            && let Some(surface) = &self.surface
        {
            self.config.width = width;
            self.config.height = height;
            surface.configure(&self.live.gpu.device, &self.config);
            self.window.request_redraw();
        }
    }

    fn sync_ime(&mut self, focused: bool) {
        let query = focused.then(|| self.live.hud.ime_query()).flatten();
        self.ime.sync(
            Instant::now(),
            &self.live.hud.tree,
            query.as_ref(),
            |area| {
                let Some(bounds) = area else {
                    return self.window.ime_capabilities().is_none()
                        || self.window.request_ime_update(ImeRequest::Disable).is_ok();
                };
                let data = ImeRequestData::default().with_cursor_area(
                    LogicalPosition::new(bounds.x, bounds.y).into(),
                    LogicalSize::new(bounds.width, bounds.height).into(),
                );
                let request = if self.window.ime_capabilities().is_some() {
                    ImeRequest::Update(data)
                } else if let Some(enable) =
                    ImeEnableRequest::new(ImeCapabilities::new().with_cursor_area(), data)
                {
                    ImeRequest::Enable(enable)
                } else {
                    return false;
                };
                self.window.request_ime_update(request).is_ok()
            },
        );
    }
    fn redraw(&mut self) -> Result<()> {
        if self.inner_size.width == 0 || self.inner_size.height == 0 {
            return Ok(());
        }
        let Some(surface) = &self.surface else {
            self.surface = Some(self.instance.create_surface(self.window.clone())?);
            self.resize(self.window.surface_size());
            return Ok(());
        };
        let (frame, suboptimal) = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => (frame, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => (frame, true),
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.resize(self.window.surface_size());
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                self.surface = None;
                self.window.request_redraw();
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                self.window.request_redraw();
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                self.overlay.visibility.set_occluded(true);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => return Err("invalid HUD surface".into()),
        };
        self.overlay.visibility.set_occluded(false);
        let surface = self.coordinates.surface();
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("fret.live_hud.surface_view"),
            ..Default::default()
        });
        self.live
            .gpu
            .draw(&mut self.live.hud, &view, surface, Instant::now())?;
        self.sync_ime(self.window.has_focus());
        self.window.pre_present_notify();
        self.live.gpu.queue.present(frame);
        if suboptimal {
            self.resize(self.window.surface_size());
        }
        Ok(())
    }
}

fn ime_input(
    adapter: &mut ImeWindowAdapter,
    tree: &UiTree,
    query: Option<&ImeQuery>,
    event: Ime,
) -> Option<InputEvent> {
    if !adapter.admit(tree, query, native_ime_window_event(&event)?) {
        return None;
    }
    Some(match event {
        Ime::Preedit(text, range) => {
            let utf16 = |byte| text.get(..byte).map(|prefix| prefix.encode_utf16().count());
            let selection_utf16 = range.and_then(|(start, end)| {
                Some(fret_core::Utf16Range::new(utf16(start)?, utf16(end)?))
            });
            InputEvent::ImePreedit {
                text: text.into(),
                selection_utf16,
            }
        }
        Ime::Commit(text) => InputEvent::TextCommit(text.into()),
        Ime::Disabled => InputEvent::ImePreedit {
            text: Default::default(),
            selection_utf16: None,
        },
        Ime::Enabled | Ime::DeleteSurrounding { .. } => return None,
    })
}

fn surface_config(
    surface: &wgpu::Surface<'_>,
    adapter: &wgpu::Adapter,
    size: PhysicalSize<u32>,
) -> Result<wgpu::SurfaceConfiguration> {
    let mut config = surface
        .get_default_config(adapter, size.width.max(1), size.height.max(1))
        .ok_or("no compatible HUD surface configuration")?;
    if let Some(format) = surface
        .get_capabilities(adapter)
        .formats
        .into_iter()
        .find(wgpu::TextureFormat::is_srgb)
    {
        config.format = format;
    }
    Ok(config)
}

fn wake_loop(proxy: EventLoopProxy) -> impl Fn() + Send + Sync + 'static {
    move || proxy.wake_up()
}

fn renderable_size(size: PhysicalSize<u32>, limit: u32) -> [u32; 2] {
    [size.width.min(limit), size.height.min(limit)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_native_context_admits_only_one_trailing_commit() {
        let mut tree = UiTree::new();
        let editor = tree.spawn(
            fret_core::NodeKind::Text("".into()),
            fret_core::NodeStyle::default()
                .with(|style| style.focus_mode = fret_core::FocusMode::All),
        );
        tree.set_text_input(editor, Some(Default::default()));
        tree.set_focus(Some(editor));
        let query = ImeQuery {
            node: editor,
            purpose: fret_core::ImePurpose::Search,
            cursor_area: fret_render::Rect::new(1.0, 2.0, 3.0, 4.0),
            clipped: false,
            marked_range_utf16: None,
        };
        let mut adapter = ImeWindowAdapter::default();
        adapter.sync(Instant::now(), &tree, Some(&query), |_| true);
        let mut route = |event| ime_input(&mut adapter, &tree, Some(&query), event);
        assert!(route(Ime::Enabled).is_none());
        assert!(
            matches!(route(Ime::Disabled), Some(InputEvent::ImePreedit { text, .. }) if text.is_empty())
        );
        assert!(route(Ime::Preedit(String::new(), None)).is_none());
        assert!(
            matches!(route(Ime::Commit("first".into())), Some(InputEvent::TextCommit(text)) if text == "first")
        );
        assert!(route(Ime::Commit("duplicate".into())).is_none());
    }

    #[test]
    fn dpi_updates_preserve_the_last_drawable_extent_until_platform_resize() {
        let mut coordinates = SurfaceCoordinates::new([1000, 690], 1.25, 1.0);
        let old_size = PhysicalSize::new(1000, 690);
        assert_eq!(coordinates.change_dpi(1.5, old_size, Some(4096)), None);
        assert_eq!(coordinates.pixels, [1000, 690]);
        assert_eq!(coordinates.logical([150.0, 300.0]), [100.0, 200.0]);
        coordinates.pixels = renderable_size(PhysicalSize::new(10_000, 828), 4096);
        assert_eq!(coordinates.pixels, [4096, 828]);
        assert_eq!(coordinates.surface().logical_size().1, 552.0);
    }
}
