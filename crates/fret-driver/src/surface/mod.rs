//! Shared backend resources and per-presentation attachments, independent of the desktop shell.

mod backoff;
#[cfg(feature = "backend-cpu")]
mod cpu;
#[cfg(feature = "backend-wgpu")]
mod gpu;
#[cfg(feature = "backend-wgpu")]
mod slots;
#[cfg(feature = "backend-wgpu")]
mod swapchain;
mod textures;

pub use backoff::{BackoffAction, SurfaceAcquireOutcome, SurfaceBackoff};
#[cfg(feature = "backend-wgpu")]
pub use slots::CompositorFrame;
#[cfg(feature = "backend-wgpu")]
pub use slots::{CompositorLayerPlacement, RenderSlotContext, RenderSlots, render_slot_id};
pub use textures::{TextureUploadError, TextureUploads};

#[cfg(feature = "backend-cpu")]
pub use cpu::SharedCpuContext;
#[cfg(feature = "vello")]
pub use gpu::VectorFrame;
#[cfg(feature = "backend-wgpu")]
pub use gpu::{
    DeviceErrorState, DeviceWakeSubscription, GpuErrorScopes, GpuStartupObserver, SharedGpuConfig,
    SharedGpuContext, WindowSubmissions,
};
#[cfg(feature = "backend-wgpu")]
pub use swapchain::DisplayColor;

#[cfg(feature = "backend-wgpu")]
pub use gpu::{GPU_RECOVERY_ATTEMPTS, GPU_RETRY_DELAY, GPU_STABLE_PERIOD};
#[cfg(feature = "backend-wgpu")]
pub use gpu::{GpuOwnership, GpuRecovery};
#[cfg(feature = "backend-wgpu")]
pub use swapchain::{GpuOptions, SwapchainPolicy, WindowGpu};
#[cfg(feature = "backend-wgpu")]
pub use swapchain::{
    config_from_capabilities, config_from_capabilities_with_policy, native_pass, window_clear,
};

#[cfg(feature = "backend-wgpu")]
use crate::{HostSessionDriver, SurfaceId};
#[cfg(feature = "backend-wgpu")]
use fret_core::WakeDemand;
#[cfg(feature = "backend-wgpu")]
use std::collections::HashMap;

/// Device-scoped resources for a session. The tree, store and draw lists stay with the host.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct SurfaceRuntime {
    /// Retained texture data available for replay after renderer changes.
    pub uploads: TextureUploads,
    /// Host draw callbacks and compositor bindings for retained render slots.
    #[cfg(feature = "backend-wgpu")]
    pub slots: RenderSlots,
    /// Whether GPU frame submission is paused for this session.
    #[cfg(feature = "backend-wgpu")]
    pub gpu_suspended: bool,
    /// Instance available for surface creation and device requests.
    #[cfg(feature = "backend-wgpu")]
    pub instance: Option<wgpu::Instance>,
    /// Installed rendering context shared by the session's surfaces.
    #[cfg(feature = "backend-wgpu")]
    pub gpu: Option<SharedGpuContext>,
    /// Policy for acquiring or reusing a device across lifecycle changes.
    #[cfg(feature = "backend-wgpu")]
    pub gpu_ownership: GpuOwnership,
    /// Error state kept available while the session replaces a lost device.
    #[cfg(feature = "backend-wgpu")]
    pub recovery_observer: Option<std::sync::Arc<DeviceErrorState>>,
    #[cfg(feature = "backend-wgpu")]
    attachments: HashMap<SurfaceId, WindowGpu>,
    #[cfg(feature = "backend-wgpu")]
    startup: Option<std::sync::Arc<dyn GpuStartupObserver>>,
    /// Optional Vello layer cache scoped to the current device.
    #[cfg(feature = "vello")]
    pub vectors: Option<fret_wgpu::VelloLayerRenderer>,
    /// Software renderer shared by windows using CPU presentation.
    #[cfg(feature = "backend-cpu")]
    pub cpu: Option<SharedCpuContext>,
}

#[cfg(feature = "backend-wgpu")]
impl SurfaceRuntime {
    /// Initializes instance ownership and any external texture limits before device installation.
    pub fn with_gpu(gpu_ownership: GpuOwnership) -> Self {
        let mut runtime = Self {
            instance: gpu_ownership.initial_instance(),
            gpu_ownership,
            ..Default::default()
        };
        if let GpuOwnership::External {
            startup: Some(config),
            ..
        } = &runtime.gpu_ownership
        {
            runtime
                .uploads
                .set_gpu_limit(Some(config.device.limits().max_texture_dimension_2d));
        }
        runtime
    }

    /// Publishes a device generation and validates future retained uploads against its limits.
    pub fn install_gpu(&mut self, mut gpu: SharedGpuContext) {
        // Direct replacements can bypass ensure_gpu during device recovery.
        if let Some(observer) = self
            .startup
            .take()
            .or_else(|| self.gpu.as_mut()?.submissions.startup.take())
        {
            gpu.submissions.startup = Some(observer);
        }
        self.uploads
            .set_gpu_limit(Some(gpu.device.limits().max_texture_dimension_2d));
        self.gpu = Some(gpu);
    }

    /// Observes the next eligible native device installation through its first successful UI present.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn observe_gpu_startup(&mut self, observer: std::sync::Arc<dyn GpuStartupObserver>) {
        self.startup = Some(observer);
    }

    /// Installs a context when eligible and reports whether this call installed one.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn ensure_gpu(
        &mut self,
        surface: Option<&wgpu::Surface<'_>>,
        prefer_hardware: bool,
    ) -> Result<bool, GpuError> {
        let Some(instance) = &self.instance else {
            return Ok(false);
        };
        if self.gpu_suspended || self.gpu.is_some() || self.lost_gpu().is_some() {
            return Ok(false);
        }
        let observer = self.startup.as_deref();
        let gpu = match &mut self.gpu_ownership {
            GpuOwnership::Owned(requirements) => SharedGpuContext::request_observed(
                instance,
                surface,
                requirements,
                prefer_hardware,
                observer,
            )?,
            GpuOwnership::External { startup, .. } => {
                let config = startup
                    .as_ref()
                    .ok_or_else(|| gpu_error("engine startup GPU is unavailable"))?;
                if let Some(observer) = observer {
                    observer.renderer_started();
                }
                let Some(gpu) = SharedGpuContext::from_shared(config)? else {
                    return Ok(false);
                };
                *startup = None;
                gpu
            }
        };
        self.install_gpu(gpu);
        Ok(true)
    }

    /// Borrows the active, recovering, or startup device observer if it reports termination.
    pub fn lost_gpu(&self) -> Option<&std::sync::Arc<DeviceErrorState>> {
        self.gpu
            .as_ref()
            .map(|gpu| &gpu.errors)
            .or(self.recovery_observer.as_ref())
            .or_else(|| self.gpu_ownership.startup_errors())
            .filter(|errors| errors.is_lost())
    }

    /// A device loss eligible for automatic recovery. Destroyed devices stay terminal.
    pub fn recoverable_gpu(&self) -> Option<&std::sync::Arc<DeviceErrorState>> {
        self.lost_gpu().filter(|errors| errors.needs_recovery())
    }

    /// Drops attachments and device resources, optionally retaining external handles for resume.
    pub fn release_gpu(&mut self, preserve_external_device: bool) {
        self.attachments.clear();
        if preserve_external_device && let (Some(instance), Some(gpu)) = (&self.instance, &self.gpu)
        {
            self.gpu_ownership.retain_external_device(instance, gpu);
        }
        #[cfg(feature = "vello")]
        {
            self.vectors = None;
        }
        if let Some(gpu) = self.gpu.take()
            && self.startup.is_none()
        {
            self.startup = gpu.submissions.startup;
        }
        self.instance = None;
        if !preserve_external_device
            || !matches!(&self.gpu_ownership, GpuOwnership::External { .. })
        {
            self.uploads.set_gpu_limit(None);
        }
    }

    /// Stops GPU frames and releases driver-owned swapchains and device-scoped resources.
    /// Embedders also drop any attachments and pass states they own. A shared device can
    /// remain live in the engine and be reused on resume. Retained uploads survive suspension.
    pub fn suspend_gpu(&mut self) {
        let destroyed = self
            .lost_gpu()
            .filter(|device| device.is_destroyed())
            .cloned();
        self.gpu_suspended = true;
        self.release_gpu(true);
        if let Some(destroyed) = destroyed {
            self.recovery_observer = Some(destroyed);
        }
    }

    /// Releases isolated-layer and backdrop targets for all driver-owned attachments.
    /// A memory warning also evicts the glyph cache. The next admitted frame rebuilds
    /// the purged state. In-flight submissions retain their resources until completion.
    pub fn purge_vram(&mut self, memory_warning: bool) {
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.renderer.purge_vram(
                self.attachments
                    .values_mut()
                    .map(|attachment| &mut attachment.pass),
                memory_warning,
            );
        }
    }

    /// Installs a caller-provided device or reuses the shared device retained by suspend.
    /// Supply a replacement after device loss. Attach the current platform surface again,
    /// then combine the returned one-shot wake with the UI's demand for the first frame.
    pub fn resume_gpu(
        &mut self,
        replacement: Option<SharedGpuConfig>,
    ) -> Result<WakeDemand, GpuError> {
        let original = match &self.gpu_ownership {
            GpuOwnership::External { requirements, .. } => Some(requirements),
            GpuOwnership::Owned(_) => None,
        };
        let config = replacement
            .as_ref()
            .or(match &self.gpu_ownership {
                GpuOwnership::External { startup, .. } => startup.as_deref(),
                GpuOwnership::Owned(_) => None,
            })
            .ok_or_else(|| gpu_error("supply a GPU configuration to resume presentation"))?;
        let requirements = config.requirements();
        requirements.validate(&config.device)?;
        if let Some(original) = original {
            original.validate(&config.device)?;
        }
        let gpu = SharedGpuContext::from_shared(config)?
            .filter(|gpu| !gpu.errors.is_lost())
            .ok_or_else(|| gpu_error("resume device is lost"))?;
        let instance = config.instance.clone();
        let requirements = original.cloned().unwrap_or(requirements);
        self.release_gpu(false);
        self.gpu_ownership = GpuOwnership::External {
            requirements,
            startup: None,
        };
        self.recovery_observer = None;
        self.instance = Some(instance);
        self.install_gpu(gpu);
        self.gpu_suspended = false;
        Ok(WakeDemand::OneShotDeadline { deadline_ns: 0 })
    }

    /// Configures a driver-owned swapchain. Create the surface from this runtime's instance.
    pub fn attach_gpu_surface(
        &mut self,
        id: SurfaceId,
        surface: wgpu::Surface<'static>,
        size: [u32; 2],
        options: GpuOptions,
    ) -> Result<(), GpuError> {
        let gpu = self.gpu_for_attachment()?;
        let attachment = WindowGpu::new(surface, gpu, size, options)?
            .ok_or_else(|| gpu_error("device lost while configuring surface"))?;
        self.attachments.insert(id, attachment);
        Ok(())
    }

    /// Configures a driver-owned swapchain, awaiting validation before publishing it.
    /// Create `surface` from this runtime's instance.
    pub async fn attach_gpu_surface_async(
        &mut self,
        id: SurfaceId,
        surface: wgpu::Surface<'static>,
        size: [u32; 2],
        options: GpuOptions,
    ) -> Result<(), GpuError> {
        let gpu = self.gpu_for_attachment()?;
        let attachment = WindowGpu::new_async(surface, gpu, size, options)
            .await?
            .ok_or_else(|| gpu_error("device lost while configuring surface"))?;
        self.attachments.insert(id, attachment);
        Ok(())
    }

    fn gpu_for_attachment(&self) -> Result<&SharedGpuContext, GpuError> {
        self.gpu
            .as_ref()
            .filter(|_| !self.gpu_suspended)
            .ok_or_else(|| gpu_error("GPU presentation is suspended or unavailable"))
    }

    /// Drops the surface's swapchain and reports whether it was attached.
    pub fn detach_gpu_surface(&mut self, id: SurfaceId) -> bool {
        self.attachments.remove(&id).is_some()
    }

    /// Runs an admitted GPU frame. The callback can acquire the driver-owned swapchain or
    /// record into an engine attachment. Retained pixels are replayed before the callback.
    /// Use [`Self::frame_gpu_async`] on browser WebGPU.
    pub fn frame_gpu<T>(
        &mut self,
        id: SurfaceId,
        demand: WakeDemand,
        monotonic_ns: u64,
        frame: impl FnOnce(&mut SharedGpuContext, Option<&mut WindowGpu>, &mut RenderSlots) -> T,
    ) -> Result<Option<T>, TextureUploadError> {
        if self.gpu_suspended || !HostSessionDriver::should_present(demand, monotonic_ns) {
            return Ok(None);
        }
        let Some(gpu) = self.gpu.as_mut().filter(|gpu| !gpu.errors.is_lost()) else {
            return Ok(None);
        };
        gpu.sync_uploads(&self.uploads)?;
        if gpu.errors.is_lost() {
            return Ok(None);
        }
        Ok(Some(frame(
            gpu,
            self.attachments.get_mut(&id),
            &mut self.slots,
        )))
    }

    /// Runs an admitted GPU frame after awaiting validation of retained uploads.
    /// The callback can await its producer and submission validation on browser WebGPU.
    pub async fn frame_gpu_async<T>(
        &mut self,
        id: SurfaceId,
        demand: WakeDemand,
        monotonic_ns: u64,
        frame: impl AsyncFnOnce(&mut SharedGpuContext, Option<&mut WindowGpu>, &mut RenderSlots) -> T,
    ) -> Result<Option<T>, TextureUploadError> {
        if self.gpu_suspended || !HostSessionDriver::should_present(demand, monotonic_ns) {
            return Ok(None);
        }
        let Some(gpu) = self.gpu.as_mut().filter(|gpu| !gpu.errors.is_lost()) else {
            return Ok(None);
        };
        gpu.sync_uploads_async(&self.uploads).await?;
        if gpu.errors.is_lost() {
            return Ok(None);
        }
        Ok(Some(
            frame(gpu, self.attachments.get_mut(&id), &mut self.slots).await,
        ))
    }
}

/// Conservative per-pass limits for mobile tile-based GPUs. The host still owns its device
/// and chooses any tighter limits needed alongside the rest of its frame budget.
#[cfg(feature = "backend-wgpu")]
pub fn mobile_tbdr_limits() -> fret_wgpu::GpuAdmissionLimits {
    let mut limits = fret_wgpu::GpuAdmissionLimits::default();
    limits.max_isolated_layers = 16;
    limits.max_nesting_depth = 4;
    limits.max_backdrop_blurs = 2;
    limits.max_blur_radius = 64;
    limits.max_clip_paths = 16;
    limits.max_offscreen_megapixels = 12;
    limits.max_attachment_dimension = 4096;
    limits.max_attachment_megapixels = 8;
    limits
}

/// Diagnostic from GPU setup, validation, presentation, or recovery.
#[cfg(feature = "backend-wgpu")]
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct GpuError(String);

#[cfg(feature = "backend-wgpu")]
impl GpuError {
    /// Wraps a diagnostic produced by a GPU backend.
    pub fn new(message: String) -> Self {
        Self(message)
    }

    /// Borrows the original backend diagnostic.
    pub fn message(&self) -> &str {
        &self.0
    }

    /// Transfers the diagnostic to the host without copying it.
    pub fn into_message(self) -> String {
        self.0
    }
}

#[cfg(feature = "backend-wgpu")]
fn gpu_error(error: impl std::fmt::Display) -> GpuError {
    GpuError(error.to_string())
}

/// Creates a native presentation surface that retains the supplied window target.
#[cfg(feature = "backend-wgpu")]
#[cfg(not(target_arch = "wasm32"))]
pub fn create_surface(
    instance: &wgpu::Instance,
    target: impl raw_window_handle::HasWindowHandle
    + raw_window_handle::HasDisplayHandle
    + Send
    + Sync
    + 'static,
) -> Result<wgpu::Surface<'static>, GpuError> {
    instance.create_surface(target).map_err(gpu_error)
}

#[cfg(all(test, feature = "backend-wgpu", not(target_arch = "wasm32")))]
mod lifecycle_tests;
