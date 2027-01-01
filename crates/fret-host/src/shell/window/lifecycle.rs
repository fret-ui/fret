use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use winit::platform::macos::WindowAttributesMacOS;
use winit::{
    dpi::{LogicalSize, PhysicalPosition},
    event_loop::ActiveEventLoop,
    window::{Window, WindowAttributes},
};

#[cfg(all(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::super::HostBackend;
#[cfg(feature = "backend-wgpu")]
use super::super::gpu::gpu_error;
use super::super::{HostConfig, HostError, HostEvent, HostSession};
#[cfg(feature = "backend-cpu")]
use super::super::{SharedCpuContext, cpu::WindowCpu};
#[cfg(feature = "backend-wgpu")]
use super::WindowGpu;
use super::{NativeWindow, WindowOptions, accessibility, live_window};
use crate::{HostWindowId, records};

// AccessKit requires every window to start hidden until its adapter is attached.
// - On macOS, wgpu 30 checks NSWindow occlusionState and returns SurfaceError::Occluded while
//   hidden, so the window must be revealed immediately after attaching AccessKit.
// - On Windows, winit delivers `RedrawRequested` exclusively from `WM_PAINT` via
//   `RedrawWindow(..., RDW_INTERNALPAINT)`, and Win32 does not dispatch `WM_PAINT` to a hidden
//   (`!WS_VISIBLE`) window, which would deadlock waiting for the first presented frame.
//   (`winit` still honors `.with_active(false)` via `SW_SHOWNOACTIVATE` for popups.)
pub(in crate::session) const DEFER_WINDOW_REVEAL: bool =
    !cfg!(any(target_os = "macos", target_os = "windows"));

pub(in crate::session) fn window_attributes(config: &HostConfig) -> WindowAttributes {
    let mut attributes = WindowAttributes::default()
        .with_title(&config.title)
        .with_visible(false)
        .with_resizable(config.resizable)
        .with_decorations(config.decorations)
        .with_transparent(config.transparent)
        .with_theme(config.theme)
        .with_surface_size(LogicalSize::new(config.width, config.height));
    if config.client_titlebar {
        #[cfg(target_os = "macos")]
        {
            attributes = attributes
                .with_decorations(true)
                .with_platform_attributes(Box::new(
                    WindowAttributesMacOS::default()
                        .with_titlebar_transparent(true)
                        .with_fullsize_content_view(true)
                        .with_title_hidden(true),
                ));
        }
        #[cfg(not(target_os = "macos"))]
        {
            attributes = attributes.with_decorations(false);
        }
        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::WindowAttributesWindows;
            attributes = attributes.with_platform_attributes(Box::new(
                WindowAttributesWindows::default().with_undecorated_shadow(true),
            ));
        }
    }
    if let Some([width, height]) = config.min_size {
        attributes = attributes.with_min_surface_size(LogicalSize::new(width, height));
    }
    if let Some([width, height]) = config.max_size {
        attributes = attributes.with_max_surface_size(LogicalSize::new(width, height));
    }
    if let Some([x, y]) = config.position {
        return attributes.with_position(PhysicalPosition::new(x, y));
    }
    attributes
}

#[cfg(feature = "backend-wgpu")]
enum PendingGpu {
    Worker(Box<super::super::gpu::GpuWarmup>),
    Synchronous(wgpu::Surface<'static>),
}

impl HostSession {
    #[cfg(feature = "system-fonts")]
    pub(in crate::session) fn update_font_density(&mut self, id: HostWindowId, scale: f32) {
        // The primary window owns the shared system cache. Custom and bundled caches opt out.
        if id == HostWindowId::PRIMARY && self.text.apply_display_scale(scale) {
            for (ui, _) in self.surfaces.values_mut() {
                ui.tree.invalidate_text_measurements();
                ui.pane.redraw();
            }
            for window in self.windows.values() {
                window.request_redraw();
            }
        }
    }

    pub(in crate::session) fn open(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        attributes: WindowAttributes,
        options: WindowOptions,
    ) -> Result<(), HostError> {
        self.open_with_setup(event_loop, id, attributes, options, |_| {})
    }

    pub(in crate::session) fn open_with_setup(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        attributes: WindowAttributes,
        options: WindowOptions,
        setup: impl FnOnce(&mut NativeWindow),
    ) -> Result<(), HostError> {
        #[cfg(all(feature = "backend-cpu", feature = "backend-wgpu"))]
        let window = self.open_with_backend(event_loop, attributes, options)?;
        #[cfg(all(feature = "backend-cpu", not(feature = "backend-wgpu")))]
        let window = self.open_cpu_window(event_loop, attributes, options)?;
        #[cfg(not(feature = "backend-cpu"))]
        let window = {
            #[cfg(not(feature = "backend-wgpu"))]
            let (window, ()) =
                self.create_native_window(event_loop, attributes, options, |_, _| ())?;
            #[cfg(feature = "backend-wgpu")]
            let window = {
                let (mut window, pending) = self.create_native_window(
                    event_loop,
                    attributes,
                    options,
                    Self::start_gpu_window,
                )?;
                self.open_gpu_window(&mut window, pending?)?;
                window
            };
            window
        };
        let mut window = window;
        #[cfg(feature = "system-fonts")]
        self.update_font_density(id, window.coordinates.dpi() as f32);
        window.titlebar.window = id;
        setup(&mut window);
        if !DEFER_WINDOW_REVEAL {
            window.window.set_visible(true);
        }
        #[cfg(target_os = "macos")]
        if let Some(menus) = &self.macos_menus {
            menus.focus(id, &window.window, window.window.has_focus());
        }
        self.native.insert(window.window.id(), id);
        self.windows.insert(id, window);
        Ok(())
    }

    fn create_native_window<T>(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        attributes: WindowAttributes,
        options: WindowOptions,
        start_backend: impl FnOnce(&mut Self, &Arc<dyn Window>) -> T,
    ) -> Result<(NativeWindow, T), HostError> {
        #[cfg(feature = "backend-wgpu")]
        let options = {
            let mut options = options;
            options.transparent = attributes.transparent;
            options
        };
        #[cfg(target_os = "macos")]
        let attributes = if !attributes.decorations
            && !attributes.resizable
            && attributes.window_level == winit::window::WindowLevel::AlwaysOnTop
        {
            attributes.with_platform_attributes(Box::new(
                WindowAttributesMacOS::default().with_fullscreen_auxiliary(true),
            ))
        } else {
            attributes
        };
        let start = self.driver.startup.as_ref().map(|_| Instant::now());
        let window: Arc<dyn Window> = event_loop
            .create_window(attributes.with_theme(options.theme))?
            .into();
        if let (Some(trace), Some(start)) = (&self.driver.startup, start) {
            trace.phases().window += start.elapsed();
        }
        // Keep surface creation on the native thread. The owned device request
        // overlaps AccessKit, IME, platform preferences, pacing and font setup.
        let pending = start_backend(self, &window);
        let start = self.driver.startup.as_ref().map(|_| Instant::now());
        if options.theme.is_some() {
            window.set_theme(options.theme);
        }
        let proxy = self
            .proxy
            .as_ref()
            .ok_or(HostError::BackendUnavailable)?
            .clone();
        let accesskit = accessibility::attach(event_loop, window.as_ref(), proxy)?;
        let window = NativeWindow::new(window, accesskit, options);
        if let (Some(trace), Some(start)) = (&self.driver.startup, start) {
            trace.phases().window += start.elapsed();
        }
        #[cfg(feature = "system-fonts")]
        if self.windows.is_empty() {
            self.text
                .select_initial_density(window.coordinates.dpi() as f32);
        }
        Ok((window, pending))
    }

    #[cfg(feature = "backend-wgpu")]
    fn start_gpu_window(
        &mut self,
        window: &Arc<dyn Window>,
    ) -> Result<Option<PendingGpu>, HostError> {
        // Later windows attach on first redraw once their popup policy is known.
        if self.rendering.gpu.is_some() || self.rendering.gpu_suspended || self.lost_gpu().is_some()
        {
            return Ok(None);
        }
        self.receive_instance()?;
        let Some(instance) = &self.rendering.instance else {
            return Ok(None);
        };
        let start = self.driver.startup.as_ref().map(|_| Instant::now());
        let surface = crate::surface::create_surface(instance, Arc::clone(window))?;
        if let (Some(trace), Some(start)) = (&self.driver.startup, start) {
            trace.phases().surface += start.elapsed();
            self.rendering.observe_gpu_startup(trace.clone());
        }
        Ok(Some(if let Some(mut warmup) = self.gpu_warmup.take() {
            warmup.request(surface)?;
            PendingGpu::Worker(warmup)
        } else {
            PendingGpu::Synchronous(surface)
        }))
    }

    #[cfg(feature = "backend-wgpu")]
    fn open_gpu_window(
        &mut self,
        window: &mut NativeWindow,
        pending: Option<PendingGpu>,
    ) -> Result<(), HostError> {
        if let Some(pending) = pending {
            let trace = self.driver.startup.clone();
            let surface = match pending {
                PendingGpu::Worker(warmup) => self.finish_gpu_warmup(&warmup)?,
                PendingGpu::Synchronous(surface) => {
                    let start = trace.as_ref().map(|_| Instant::now());
                    self.ensure_gpu(Some(&surface))?;
                    if let (Some(trace), Some(start)) = (&trace, start) {
                        trace.device_finished(start);
                    }
                    surface
                }
            };
            let configure_start = trace.as_ref().map(|_| Instant::now());
            let size = window.inner_size;
            if let Some(gpu) = &self.rendering.gpu {
                let result = WindowGpu::new_with_policy(
                    surface,
                    gpu,
                    size.into(),
                    window.swapchain_policy(),
                );
                if let Some(graphics) = window.surface_schedule.finish_configuration(
                    result,
                    &mut window.gpu,
                    Instant::now(),
                )? {
                    window.install_gpu(graphics, size);
                }
            }
            if let (Some(trace), Some(start)) = (trace, configure_start) {
                trace.phases().surface += start.elapsed();
            }
            if self.windows.is_empty() && self.prefers_hardware_gpu() && self.lost_gpu().is_some() {
                return Err(gpu_error("device lost during startup"));
            }
        }
        Ok(())
    }

    #[cfg(all(feature = "backend-cpu", feature = "backend-wgpu"))]
    fn open_with_backend(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        attributes: WindowAttributes,
        options: WindowOptions,
    ) -> Result<NativeWindow, HostError> {
        if self.config.backend == HostBackend::Cpu || self.rendering.cpu.is_some() {
            return self.open_cpu_window(event_loop, attributes, options);
        }
        let (mut window, pending) = self.create_native_window(
            event_loop,
            attributes.clone(),
            options,
            Self::start_gpu_window,
        )?;
        match pending.and_then(|pending| self.open_gpu_window(&mut window, pending)) {
            Err(error) if self.windows.is_empty() && self.prefers_hardware_gpu() => {
                // Release the GPU's window surface before initializing software presentation.
                drop(window);
                self.release_gpu(false);
                self.open_cpu_window(event_loop, attributes, options)
                    .map_err(|cpu| HostError::BackendStartup {
                        gpu: error.to_string(),
                        cpu: Box::new(cpu),
                    })
            }
            result => result.map(|()| window),
        }
    }

    #[cfg(feature = "backend-cpu")]
    fn open_cpu_window(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        attributes: WindowAttributes,
        options: WindowOptions,
    ) -> Result<NativeWindow, HostError> {
        let (mut window, ()) = self.create_native_window(
            event_loop,
            attributes.with_transparent(false),
            options,
            |_, _| (),
        )?;
        let display = match &mut self.cpu_display {
            Some(display) => display,
            slot => slot.insert(
                softbuffer::Context::new(event_loop.owned_display_handle())
                    .map_err(crate::CpuPresentError::from)?,
            ),
        };
        window.cpu = Some(WindowCpu::new(display, Arc::clone(&window.window))?);
        self.rendering.cpu.get_or_insert_with(SharedCpuContext::new);
        Ok(window)
    }

    records! {
        pub(in crate::session) fn retire(&mut self, event_loop: &dyn ActiveEventLoop, id: HostWindowId) {
            self.revoke_window_close(id);
            self.clear_drag(event_loop, Some(id));
            self.drag.native.forget_window(id);
            let Some(window) = live_window(&mut self.windows, id) else { return; };
            window.show(None, &mut self.surfaces, (&mut self.pointer_lock, id), Instant::now());
            window.pending = None;
            window.retiring = true;
            #[cfg(target_os = "macos")]
            if let Some(menus) = &self.macos_menus { menus.retire(id); }
            #[cfg(target_os = "windows")]
            self.modal_redraw.schedule(&window.window, None);
            window.window.set_visible(false);
            window.files = Default::default();
            let Some(proxy) = self.proxy.clone() else { return; };
            #[cfg(feature = "backend-wgpu")]
            if let Some(gpu) = self.rendering.gpu.as_ref().filter(|gpu| !gpu.errors.is_lost()) {
                gpu.queue.on_submitted_work_done(move || {
                    let _ = proxy.send_event(HostEvent::GpuDrained(id));
                });
                return;
            }
            let _ = proxy.send_event(HostEvent::GpuDrained(id));
        }

        pub(in crate::session) fn shutdown(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.clear_drag(event_loop, None);
            self.exiting = true;
            self.shutdown_deadline = Some(Instant::now() + Duration::from_secs(2));
            for id in self.windows.keys().copied().collect::<Vec<_>>() {
                self.retire(event_loop, id);
            }
        }
    }
}
