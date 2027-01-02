use std::sync::Arc;

use crate::surface::DeviceWakeSubscription;
#[cfg(feature = "vello")]
use fret_render::TextureId;
use fret_wgpu::{RendererPipelineCache, WgpuUiRenderer};

#[cfg(feature = "vello")]
pub use crate::surface::VectorFrame;
pub use crate::surface::{DeviceErrorState, SharedGpuConfig, SharedGpuContext};
pub(super) use crate::surface::{GpuOwnership, GpuRecovery};

use super::window::WindowGpu;
use super::{HostApp, HostBackend, HostError, HostEvent, HostEventProxy, HostSession};

use super::StartupTrace;
use crate::surface::SurfaceRuntime;
use std::sync::mpsc;
use std::time::Instant;

pub(super) enum WarmupOutcome {
    Ready(wgpu::Instance, Box<SharedGpuContext>),
    /// Primary probe failed; return the `Instance` to the main thread so it is reused
    /// instead of dropped on the exiting `fret-gpu` worker thread (avoiding Mesa `dzn`
    /// `dlclose` + glibc `__nptl_deallocate_tsd` crashes and duplicate instance creation).
    Failed {
        primary_instance: Option<wgpu::Instance>,
        error: crate::surface::GpuError,
    },
}

pub(super) enum WarmupPoll {
    Ready(Box<SharedGpuContext>),
    /// Primary hardware probe finished without a usable GPU; the main thread may run
    /// display-handle-aware fallback (e.g. OpenGL/EGL or software) before giving up.
    FallbackEligible {
        primary_instance: Option<wgpu::Instance>,
        error: HostError,
    },
    /// Timed out or worker exited unexpectedly; never re-enter a potentially stuck driver.
    Fatal(HostError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BackendTiers {
    pub(super) primary: wgpu::Backends,
    pub(super) fallback: wgpu::Backends,
}

impl BackendTiers {
    pub(super) fn from_env() -> Self {
        Self::resolve(
            wgpu::Backends::from_env(),
            wgpu::Instance::enabled_backend_features(),
        )
    }

    fn resolve(env_backends: Option<wgpu::Backends>, enabled: wgpu::Backends) -> Self {
        if let Some(explicit) = env_backends {
            return Self {
                primary: explicit,
                fallback: wgpu::Backends::empty(),
            };
        }
        let primary = (wgpu::Backends::all() - wgpu::Backends::GL) & enabled;
        let fallback = wgpu::Backends::GL & enabled;
        if primary.is_empty() {
            Self {
                primary: fallback,
                fallback: wgpu::Backends::empty(),
            }
        } else {
            Self { primary, fallback }
        }
    }

    pub(super) const fn has_fallback(self) -> bool {
        !self.fallback.is_empty()
    }
}

// Each receiver is a unique generation token. Dropping it revokes the worker's
// right to publish, without joining a potentially stuck graphics driver.
pub(super) struct GpuWarmup {
    ready: mpsc::Receiver<WarmupOutcome>,
    trace: Option<Arc<StartupTrace>>,
    pub(super) deadline: Instant,
    wake: Arc<std::sync::OnceLock<winit::event_loop::EventLoopProxy>>,
}

impl GpuWarmup {
    pub(super) fn subscribe(&self, proxy: &HostEventProxy) {
        self.wake.get_or_init(|| proxy.wake.clone());
    }

    fn poll(&self, now: Instant) -> Option<WarmupPollResult> {
        match self.ready.try_recv() {
            Ok(WarmupOutcome::Ready(instance, gpu)) => Some(WarmupPollResult::Ready(instance, gpu)),
            Ok(WarmupOutcome::Failed {
                primary_instance,
                error,
            }) => Some(WarmupPollResult::FallbackEligible {
                primary_instance,
                error: error.into(),
            }),
            Err(mpsc::TryRecvError::Empty) if now < self.deadline => None,
            Err(mpsc::TryRecvError::Empty) => {
                Some(WarmupPollResult::Fatal(gpu_error("GPU startup timed out")))
            }
            Err(mpsc::TryRecvError::Disconnected) => Some(WarmupPollResult::Fatal(gpu_error(
                "GPU startup worker stopped",
            ))),
        }
    }
}

enum WarmupPollResult {
    Ready(wgpu::Instance, Box<SharedGpuContext>),
    FallbackEligible {
        primary_instance: Option<wgpu::Instance>,
        error: HostError,
    },
    Fatal(HostError),
}

pub(super) fn create_owned_instance(
    backends: wgpu::Backends,
    display: Option<winit::event_loop::OwnedDisplayHandle>,
) -> (wgpu::Instance, std::time::Duration) {
    let start = Instant::now();
    let mut descriptor = match display {
        Some(display) => {
            wgpu::InstanceDescriptor::new_with_display_handle_from_env(Box::new(display))
        }
        None => wgpu::InstanceDescriptor::new_without_display_handle_from_env(),
    };
    descriptor.backends = backends;
    (wgpu::Instance::new(descriptor), start.elapsed())
}

pub(super) struct OwnedGpuRequest<'a> {
    pub(super) ownership: &'a GpuOwnership,
    pub(super) display: Option<winit::event_loop::OwnedDisplayHandle>,
    pub(super) reused_primary: Option<wgpu::Instance>,
    pub(super) skip_primary_hw: bool,
    pub(super) prefer_hardware: bool,
    pub(super) observer: Option<&'a dyn crate::surface::GpuStartupObserver>,
}

/// Acquires an owned GPU on the main thread with display-handle support for OpenGL/EGL,
/// trying `PRIMARY` hardware first, then lazy `GL` hardware, then software if allowed.
/// Any previous attempt's surfaces `S` are dropped before preparing surfaces on another
/// instance so two `wgpu::Surface` handles never coexist for the same OS window.
pub(super) fn acquire_owned_gpu<S>(
    request: OwnedGpuRequest<'_>,
    mut make_surfaces: impl FnMut(&wgpu::Instance) -> Result<S, HostError>,
    surface_of: impl Fn(&S) -> Option<&wgpu::Surface<'_>>,
) -> Result<(wgpu::Instance, S, SharedGpuContext, std::time::Duration), HostError> {
    let OwnedGpuRequest {
        ownership,
        display,
        reused_primary,
        skip_primary_hw,
        prefer_hardware,
        observer,
    } = request;
    let GpuOwnership::Owned(requirements) = ownership else {
        return Err(gpu_error("owned GPU requirements are unavailable"));
    };
    let tiers = BackendTiers::from_env();
    let tier_backends = [tiers.primary, tiers.fallback];
    let mut instances: [Option<wgpu::Instance>; 2] = [reused_primary, None];
    let mut instance_elapsed = std::time::Duration::ZERO;

    // (tier_index, software_only, prefer_hw)
    let mut steps = [(0usize, false, false); 4];
    let mut step_count = 0usize;
    if !tiers.has_fallback() {
        steps[step_count] = (0, false, prefer_hardware);
        step_count += 1;
    } else {
        if !skip_primary_hw {
            steps[step_count] = (0, false, true);
            step_count += 1;
        }
        steps[step_count] = (1, false, true);
        step_count += 1;
        if !prefer_hardware {
            steps[step_count] = (0, true, false);
            step_count += 1;
            steps[step_count] = (1, true, false);
            step_count += 1;
        }
    }

    let mut best_err: Option<(HostError, bool)> = None;
    for &(tier, software_only, step_prefer_hw) in &steps[..step_count] {
        let instance = instances[tier].get_or_insert_with(|| {
            let (inst, elapsed) = create_owned_instance(tier_backends[tier], display.clone());
            instance_elapsed += elapsed;
            inst
        });
        let (err, specific) = match make_surfaces(instance) {
            Ok(surfaces) => {
                let res = if software_only {
                    SharedGpuContext::request_software_observed(
                        instance,
                        surface_of(&surfaces),
                        requirements,
                        observer,
                    )
                } else {
                    SharedGpuContext::request_observed(
                        instance,
                        surface_of(&surfaces),
                        requirements,
                        step_prefer_hw,
                        observer,
                    )
                };
                match res {
                    Ok(gpu) => {
                        let winning = instances[tier].take().expect("initialized tier instance");
                        return Ok((winning, surfaces, gpu, instance_elapsed));
                    }
                    Err(err) => {
                        drop(surfaces);
                        let msg = err.to_string();
                        let specific = msg != "no compatible graphics adapter"
                            && msg != "no compatible hardware adapter";
                        (HostError::from(err), specific)
                    }
                }
            }
            // Surface creation failure (e.g. EGL/Wayland mismatch) is more diagnostic
            // than a generic "no compatible adapter" error from an earlier tier.
            Err(err) => (err, true),
        };
        if best_err.as_ref().is_none_or(|(_, prev)| !*prev && specific) {
            best_err = Some((err, specific));
        }
    }

    match best_err {
        Some((err, true)) => Err(err),
        Some((err, false)) if prefer_hardware => Err(err),
        _ => Err(gpu_error("no compatible graphics adapter")),
    }
}

pub(super) fn start_rendering(
    config: &super::HostConfig,
    ownership: GpuOwnership,
    trace: Option<&Arc<StartupTrace>>,
) -> (SurfaceRuntime, Option<Box<GpuWarmup>>) {
    if config.backend == HostBackend::Cpu {
        return (SurfaceRuntime::default(), None);
    }
    if matches!(&ownership, GpuOwnership::Owned(_)) {
        let warmup = start_warmup(config, &ownership, trace);
        let mut rendering = SurfaceRuntime::default();
        rendering.gpu_ownership = ownership;
        return (rendering, warmup);
    }
    (SurfaceRuntime::with_gpu(ownership), None)
}

fn start_warmup(
    config: &super::HostConfig,
    ownership: &GpuOwnership,
    trace: Option<&Arc<StartupTrace>>,
) -> Option<Box<GpuWarmup>> {
    let GpuOwnership::Owned(requirements) = ownership else {
        return None;
    };
    let tiers = BackendTiers::from_env();
    // OpenGL/EGL on Wayland and X11 needs the event loop's OwnedDisplayHandle to bind
    // window surfaces; defer GL-only or explicit WGPU_BACKEND=gl startup to the main thread.
    if tiers.primary.contains(wgpu::Backends::GL) {
        return None;
    }
    let requirements = requirements.clone();
    let prefer_hardware = cfg!(feature = "backend-cpu") && config.backend == HostBackend::Auto;
    // When a lazy GL tier exists, only accept hardware during display-less warmup so
    // software Vulkan never shadows hardware OpenGL on GL-only hosts.
    let warmup_prefer_hardware = prefer_hardware || tiers.has_fallback();
    // A late completion cannot update the active generation's timings.
    let observer = StartupTrace::enabled(trace.is_some());
    let (finish, ready) = mpsc::channel();
    let warmup = Box::new(GpuWarmup {
        ready,
        trace: observer.clone(),
        deadline: Instant::now() + std::time::Duration::from_secs(15),
        wake: Arc::default(),
    });
    let wake = Arc::downgrade(&warmup.wake);
    // Only window-independent handles cross this boundary. The UI thread
    // validates presentation support after it receives the candidate.
    let _worker = std::thread::Builder::new()
        .name("fret-gpu".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let (instance, instance_elapsed) = create_owned_instance(tiers.primary, None);
                if let Some(trace) = &observer {
                    trace.phases().instance += instance_elapsed;
                }
                if wake.strong_count() == 0 {
                    return None;
                }
                let start = observer.as_ref().map(|_| Instant::now());
                let result = SharedGpuContext::request_observed(
                    &instance,
                    None,
                    &requirements,
                    warmup_prefer_hardware,
                    observer
                        .as_deref()
                        .map(|trace| trace as &dyn crate::surface::GpuStartupObserver),
                );
                match result {
                    Ok(gpu) => {
                        if let (Some(trace), Some(start)) = (&observer, start) {
                            trace.device_finished(start);
                        }
                        Some(WarmupOutcome::Ready(instance, Box::new(gpu)))
                    }
                    Err(error) => {
                        if let Some(trace) = &observer {
                            trace.phases().renderer_start = None;
                        }
                        Some(WarmupOutcome::Failed {
                            primary_instance: Some(instance),
                            error,
                        })
                    }
                }
            }));
            if let Ok(Some(result)) = result {
                let _ = finish.send(result);
            }
            drop(finish);
            if let Some(wake) = wake.upgrade()
                && let Some(proxy) = wake.get()
            {
                proxy.wake_up();
            }
        });
    Some(warmup)
}

impl StartupTrace {
    pub(super) fn identify_gpu(&self, adapter: &wgpu::Adapter) {
        let info = adapter.get_info();
        let mut p = self.phases();
        p.backend = Some(format!("{:?}", info.backend));
        p.adapter = Some(info.name);
        p.dx12_compiler = std::env::var("WGPU_DX12_COMPILER").ok();
    }

    pub(super) fn device_finished(&self, start: Instant) {
        let end = Instant::now();
        let mut phases = self.phases();
        let renderer = phases.renderer_start.take().unwrap_or(end);
        phases.adapter_device += renderer.saturating_duration_since(start);
        phases.renderer += end.saturating_duration_since(renderer);
    }
}

fn observe_gpu(
    proxy: Option<&HostEventProxy>,
    gpu: &SharedGpuContext,
) -> Option<DeviceWakeSubscription> {
    let proxy = proxy?.clone();
    Some(gpu.errors.attach(Arc::new(move |device, error, lost| {
        let _ = proxy.send_event(HostEvent::GpuError {
            device,
            error,
            lost,
        });
    })))
}

pub(super) type PipelineCacheFactory =
    dyn Fn(&wgpu::Adapter, &WgpuUiRenderer) -> Option<RendererPipelineCache>;

impl HostSession {
    /// Opts into a device-local pipeline cache at startup and on every GPU rebuild.
    /// The factory runs on the host thread only for devices with PIPELINE_CACHE enabled.
    /// Call [WgpuUiRenderer::create_pipeline_cache] on the supplied renderer, creating
    /// a fresh handle on its device, or return None. Never rewrap a previous device's
    /// handle. Allow creation errors to reach the driver's validation scopes.
    /// Failed or foreign candidates leave the active cache unchanged. Persist only
    /// compatible bytes from [SharedGpuContext::pipeline_cache_data] across rebuilds.
    #[must_use]
    pub fn with_pipeline_cache(
        mut self,
        create: impl Fn(&wgpu::Adapter, &WgpuUiRenderer) -> Option<RendererPipelineCache> + 'static,
    ) -> Self {
        if let Some(gpu) = &mut self.rendering.gpu {
            gpu.install_pipeline_cache(&create);
        }
        self.pipeline_cache_factory = Some(Box::new(create));
        self
    }

    pub(super) fn prefers_hardware_gpu(&self) -> bool {
        cfg!(feature = "backend-cpu")
            && self.config.backend == HostBackend::Auto
            && matches!(&self.rendering.gpu_ownership, GpuOwnership::Owned(_))
    }

    /// Evicts a host-owned vector layer and its texture registration. Remove UI references
    /// to this ID before preparing that surface again.
    #[cfg(feature = "vello")]
    #[must_use]
    pub fn remove_vello_layer(&mut self, texture: TextureId) -> bool {
        if !self
            .rendering
            .vectors
            .as_mut()
            .is_some_and(|layers| layers.remove(fret_wgpu::VelloLayerId(texture.0)))
        {
            return false;
        }
        if let Some(gpu) = &mut self.rendering.gpu {
            let _ = gpu.renderer.unregister_external_texture(texture);
        }
        true
    }

    pub(super) fn poll_gpu_warmup(&mut self, now: Instant) -> Option<WarmupPoll> {
        let result = self.gpu_warmup.as_ref()?.poll(now)?;
        let warmup = self.gpu_warmup.take()?;
        Some(match result {
            WarmupPollResult::Ready(instance, gpu) => {
                if let (Some(startup), Some(worker)) = (&self.driver.startup, warmup.trace) {
                    let mut phases = startup.phases();
                    let completed = worker.phases();
                    phases.instance += completed.instance;
                    phases.adapter_device += completed.adapter_device;
                    phases.renderer += completed.renderer;
                }
                self.rendering.instance = Some(instance);
                WarmupPoll::Ready(gpu)
            }
            WarmupPollResult::FallbackEligible {
                primary_instance,
                error,
            } => WarmupPoll::FallbackEligible {
                primary_instance,
                error,
            },
            WarmupPollResult::Fatal(err) => WarmupPoll::Fatal(err),
        })
    }

    pub(super) fn ensure_gpu(
        &mut self,
        surface: Option<&wgpu::Surface<'_>>,
    ) -> Result<(), HostError> {
        if self.gpu_warmup.is_some() {
            return Err(gpu_error("GPU startup still pending"));
        }
        let prefer_hardware = self.prefers_hardware_gpu();
        if self.rendering.ensure_gpu(surface, prefer_hardware)?
            && let Some(gpu) = &mut self.rendering.gpu
        {
            if let Some(create) = &self.pipeline_cache_factory {
                gpu.install_pipeline_cache(create);
            }
            if let Some(trace) = &self.driver.startup {
                trace.identify_gpu(&gpu.adapter);
            }
            self.gpu_wake = observe_gpu(self.proxy.as_ref(), gpu);
        }
        Ok(())
    }

    pub(super) fn lost_gpu(&self) -> Option<&Arc<DeviceErrorState>> {
        self.rendering.lost_gpu()
    }

    pub(super) fn install_gpu(&mut self, gpu: SharedGpuContext) {
        self.gpu_wake = None;
        if let Some(trace) = &self.driver.startup {
            trace.identify_gpu(&gpu.adapter);
        }
        self.gpu_wake = observe_gpu(self.proxy.as_ref(), &gpu);
        self.rendering.install_gpu(gpu);
    }

    pub(super) fn recover_gpu(
        &mut self,
        app: &mut impl HostApp,
        lost: &DeviceErrorState,
    ) -> Result<(), HostError> {
        if lost.is_destroyed() {
            return Ok(());
        }
        self.rebuild_gpu(app, Some(lost))
    }

    pub(super) fn suspend_graphics(&mut self, app: &mut impl HostApp) {
        if self.config.backend == HostBackend::Cpu || self.rendering.gpu_suspended {
            return;
        }
        #[cfg(feature = "backend-cpu")]
        if self.rendering.cpu.is_some() {
            return;
        }
        self.drop_gpu_attachments();
        self.gpu_wake = None;
        self.resume_warmup = self.gpu_warmup.take().is_some();
        self.rendering.suspend_gpu();
        app.purge_gpu_resources();
    }

    pub(super) fn resume_graphics(&mut self, app: &mut impl HostApp) -> Result<(), HostError> {
        if !self.rendering.gpu_suspended {
            return Ok(());
        }
        if std::mem::take(&mut self.resume_warmup) {
            // An interrupted first startup still has no device to recover. A
            // synchronous rebuild here could re-enter the same stalled driver.
            self.gpu_warmup = start_warmup(
                &self.config,
                &self.rendering.gpu_ownership,
                self.driver.startup.as_ref(),
            );
            if let (Some(warmup), Some(proxy)) = (&self.gpu_warmup, &self.proxy) {
                warmup.subscribe(proxy);
            }
            self.rendering.gpu_suspended = false;
            return Ok(());
        }
        let lost = self.lost_gpu().cloned();
        if lost.as_ref().is_some_and(|device| device.is_destroyed()) {
            return Ok(());
        }
        self.rebuild_gpu(app, lost.as_deref())?;
        self.rendering.gpu_suspended = false;
        Ok(())
    }

    pub(super) fn release_gpu(&mut self, preserve_external_device: bool) {
        self.drop_gpu_attachments();
        self.gpu_wake = None;
        self.gpu_warmup = None;
        self.resume_warmup = false;
        self.rendering.release_gpu(preserve_external_device);
    }

    fn drop_gpu_attachments(&mut self) {
        for window in self.windows.values_mut() {
            window.gpu = None;
            window.frame = None;
            window.surface_schedule = Default::default();
            window.pacing.reset();
        }
    }

    fn rebuild_gpu(
        &mut self,
        app: &mut impl HostApp,
        lost: Option<&DeviceErrorState>,
    ) -> Result<(), HostError> {
        self.rendering.recovery_observer = None;
        self.release_gpu(lost.is_none());

        let collect_surfaces = |instance: &wgpu::Instance,
                                windows: &std::collections::HashMap<
            crate::HostWindowId,
            crate::session::window::NativeWindow,
        >|
         -> Result<
            (
                Vec<(
                    crate::HostWindowId,
                    winit::dpi::PhysicalSize<u32>,
                    wgpu::Surface<'static>,
                    fret_driver::surface::SwapchainPolicy,
                )>,
                Vec<(crate::HostWindowId, HostError)>,
            ),
            HostError,
        > {
            let mut active_ids: Vec<_> = windows
                .iter()
                .filter(|(_, window)| !window.retiring)
                .map(|(&id, _)| id)
                .collect();
            active_ids.sort_unstable();
            let mut surfaces = Vec::with_capacity(active_ids.len());
            let mut secondary_errors = Vec::new();
            for id in active_ids {
                let Some(window) = windows.get(&id) else {
                    continue;
                };
                let size = window.window.surface_size();
                if size.width == 0 || size.height == 0 {
                    continue;
                }
                match crate::surface::create_surface(instance, Arc::clone(&window.window)) {
                    Ok(surface) => surfaces.push((id, size, surface, window.swapchain_policy())),
                    Err(error) if id == crate::HostWindowId::PRIMARY => {
                        return Err(HostError::from(error));
                    }
                    Err(error) => {
                        secondary_errors.push((id, HostError::from(error)));
                    }
                }
            }
            Ok((surfaces, secondary_errors))
        };

        let (instance, (surfaces, mut secondary_errors), mut gpu) =
            match &mut self.rendering.gpu_ownership {
                ownership @ GpuOwnership::Owned(_) => {
                    let windows = &self.windows;
                    let (instance, collected, gpu, _) = acquire_owned_gpu(
                        OwnedGpuRequest {
                            ownership,
                            display: self.display_handle.clone(),
                            reused_primary: None,
                            skip_primary_hw: false,
                            prefer_hardware: false,
                            observer: None,
                        },
                        |instance| collect_surfaces(instance, windows),
                        |(surfaces, _)| surfaces.first().map(|(_, _, surface, _)| surface),
                    )?;
                    (instance, collected, gpu)
                }
                GpuOwnership::External {
                    requirements,
                    startup,
                } => {
                    if let Some(lost) = lost {
                        let config = app
                            .recover_shared_gpu(lost)
                            .ok_or_else(|| gpu_error("engine replacement GPU is unavailable"))?;
                        *startup = Some(Box::new(config));
                    }
                    let config = startup
                        .as_ref()
                        .ok_or_else(|| gpu_error("engine resume GPU is unavailable"))?;
                    self.rendering.recovery_observer = Some(Arc::clone(&config.errors));
                    config.requirements().validate(&config.device)?;
                    requirements.validate(&config.device)?;
                    if config.errors.is_lost() {
                        return Err(gpu_error("engine replacement device is already lost"));
                    }
                    let instance = config.instance.clone();
                    let collected = collect_surfaces(&instance, &self.windows)?;
                    let gpu = SharedGpuContext::from_shared(config)?
                        .ok_or_else(|| gpu_error("engine replacement device is already lost"))?;
                    (instance, collected, gpu)
                }
            };
        self.rendering.recovery_observer = Some(Arc::clone(&gpu.errors));
        if let Some(create) = &self.pipeline_cache_factory {
            gpu.install_pipeline_cache(create);
        }
        let mut windows = Vec::with_capacity(surfaces.len());
        for (id, size, surface, policy) in surfaces {
            match WindowGpu::new_with_policy(surface, &gpu, size.into(), policy) {
                Ok(Some(graphics)) => windows.push((id, size, graphics)),
                Ok(None) => {
                    return Err(gpu_error("replacement GPU lost while configuring windows"));
                }
                Err(error) => {
                    if gpu.errors.is_lost() {
                        return Err(gpu_error("replacement GPU lost while configuring windows"));
                    }
                    if id == crate::HostWindowId::PRIMARY {
                        return Err(HostError::from(error));
                    }
                    secondary_errors.push((id, HostError::from(error)));
                }
            }
        }
        if gpu.errors.is_lost() {
            return Err(gpu_error("replacement GPU lost before recovery completed"));
        }
        #[cfg(feature = "vello")]
        let vectors = fret_wgpu::VelloLayerRenderer::new(&gpu.device, &gpu.queue);
        app.on_gpu_recovered(&mut gpu);
        if gpu.errors.is_lost() {
            app.purge_gpu_resources();
            return Err(gpu_error(
                "replacement GPU lost during rebuild of application resources",
            ));
        }
        for (id, size, graphics) in windows {
            if let Some(window) = self.windows.get_mut(&id) {
                window.install_gpu(graphics, size);
                window.request_redraw();
            }
        }
        self.rendering.instance = Some(instance);
        #[cfg(feature = "vello")]
        {
            self.rendering.vectors = Some(vectors);
        }
        if let GpuOwnership::External { startup, .. } = &mut self.rendering.gpu_ownership {
            *startup = None;
        }
        self.install_gpu(gpu);
        for (ui, _) in self.surfaces.values_mut() {
            ui.pane.redraw();
        }
        self.rendering.recovery_observer = None;
        for (id, error) in secondary_errors {
            app.on_error(id, &error.to_string());
        }
        Ok(())
    }
}

pub(super) fn gpu_error(error: impl std::fmt::Display) -> HostError {
    HostError::Gpu(error.to_string())
}

#[cfg(test)]
#[path = "test_support/gpu_recovery.rs"]
mod tests;
