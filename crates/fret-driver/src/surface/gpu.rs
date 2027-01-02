use crate::driver_core::Instant;

use std::collections::BTreeMap;
#[cfg(not(target_arch = "wasm32"))]
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError, Weak,
    atomic::{AtomicU8, Ordering},
};
use std::time::Duration;

#[cfg(feature = "vello")]
use fret_render::{TextureId, UiSurface, UvRect};
use fret_wgpu::{GammaParams, StagingRing, WgpuUiRenderer};

use super::{GpuError, TextureUploadError, TextureUploads, gpu_error, textures::GpuTextureCache};

type DeviceWake = dyn Fn(Arc<DeviceErrorState>, Arc<str>, bool) + Send + Sync;

#[derive(Default)]
struct DeviceStatus {
    latest: Option<Arc<str>>,
    pending: Option<(Arc<str>, bool)>,
    wakes: BTreeMap<u64, Arc<DeviceWake>>,
    next_wake: u64,
}

impl std::fmt::Debug for DeviceStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceStatus").finish_non_exhaustive()
    }
}

/// A per-device observer shared between the native host and an embedding engine.
#[derive(Default)]
pub struct DeviceErrorState {
    termination: AtomicU8,
    status: Mutex<DeviceStatus>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum DeviceTermination {
    Live,
    RecoverableLoss,
    Destroyed,
}

/// Keeps one device wake callback registered. Dropping it removes that callback.
#[must_use = "dropping the subscription unregisters its callback"]
#[derive(Debug)]
pub struct DeviceWakeSubscription {
    device: Weak<DeviceErrorState>,
    id: u64,
}

impl Drop for DeviceWakeSubscription {
    fn drop(&mut self) {
        if let Some(device) = self.device.upgrade() {
            let callback = device.lock_status().wakes.remove(&self.id);
            drop(callback);
        }
    }
}

impl std::fmt::Debug for DeviceErrorState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceErrorState")
            .field("lost", &self.is_lost())
            .finish_non_exhaustive()
    }
}

impl DeviceErrorState {
    /// Shares the latest recorded device diagnostic, if any.
    pub fn latest(&self) -> Option<Arc<str>> {
        self.lock_status().latest.clone()
    }

    /// Reports either recoverable device loss or intentional destruction.
    pub fn is_lost(&self) -> bool {
        self.termination.load(Ordering::Acquire) != DeviceTermination::Live as u8
    }

    /// Whether the owner intentionally destroyed a live device.
    pub fn is_destroyed(&self) -> bool {
        self.termination.load(Ordering::Acquire) == DeviceTermination::Destroyed as u8
    }

    /// Whether the device stopped accepting work and may be recovered automatically.
    pub fn needs_recovery(&self) -> bool {
        self.termination.load(Ordering::Acquire) == DeviceTermination::RecoverableLoss as u8
    }

    /// Runs the operation only if the device is live at the time of the check.
    pub fn if_live<T>(&self, operation: impl FnOnce() -> T) -> Option<T> {
        (!self.is_lost()).then(operation)
    }

    /// Forward an uncaptured error from the device's existing error fan-out.
    pub fn report_error(self: &Arc<Self>, error: impl Into<Arc<str>>) {
        self.report(error.into(), false);
    }

    /// Forward the terminal device callback. Destruction preserves any previously reported loss.
    pub fn report_loss(self: &Arc<Self>, reason: wgpu::DeviceLostReason, message: &str) {
        if reason == wgpu::DeviceLostReason::Destroyed {
            let mut status = self.lock_status();
            if !self.is_lost() {
                self.termination
                    .store(DeviceTermination::Destroyed as u8, Ordering::Release);
                status.pending = None;
            }
        } else {
            self.report(format!("device lost ({reason:?}): {message}").into(), true);
        }
    }

    /// Retires a device after a terminal GPU failure, including allocation failure.
    pub fn request_recovery(self: &Arc<Self>, error: impl Into<Arc<str>>) {
        self.report(error.into(), true);
    }

    fn report(self: &Arc<Self>, error: Arc<str>, lost: bool) {
        let mut status = self.lock_status();
        if self.is_lost() {
            return;
        }
        status.latest = Some(error.clone());
        if lost {
            self.termination
                .store(DeviceTermination::RecoverableLoss as u8, Ordering::Release);
        }
        if status.wakes.is_empty() {
            status.pending = Some((error, lost));
            return;
        }
        let wakes: Vec<_> = status.wakes.values().cloned().collect();
        drop(status);
        for wake in wakes {
            if self.is_destroyed() {
                break;
            }
            wake(Arc::clone(self), Arc::clone(&error), lost);
        }
    }

    /// Subscribes to device errors and delivers any pending diagnostic on attachment.
    pub fn attach(self: &Arc<Self>, wake: Arc<DeviceWake>) -> DeviceWakeSubscription {
        let mut status = self.lock_status();
        let id = status.next_wake;
        status.next_wake = id
            .checked_add(1)
            .expect("device wake registration space exhausted");
        status.wakes.insert(id, wake.clone());
        let pending = status.pending.take();
        drop(status);
        if let Some((error, lost)) = pending
            && !self.is_destroyed()
        {
            wake(Arc::clone(self), error, lost);
        }
        DeviceWakeSubscription {
            device: Arc::downgrade(self),
            id,
        }
    }

    fn lock_status(&self) -> MutexGuard<'_, DeviceStatus> {
        self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers this observer for the device's uncaptured errors and terminal loss callback.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn install(self: &Arc<Self>, device: &wgpu::Device) {
        let uncaptured = Arc::clone(self);
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            uncaptured.report_error(error.to_string());
        }));
        let dropped = Arc::clone(self);
        device
            .set_device_lost_callback(move |reason, message| dropped.report_loss(reason, &message));
    }
}

/// Error scopes for a GPU operation that must be accepted before publishing state.
#[derive(Debug)]
pub struct GpuErrorScopes {
    // Unresolved guards pop in field declaration order.
    /// Validation scope shared with optional vector producer passes.
    pub validation: Option<wgpu::ErrorScopeGuard>,
    memory: wgpu::ErrorScopeGuard,
    internal: wgpu::ErrorScopeGuard,
}

impl GpuErrorScopes {
    /// Pushes internal, out-of-memory, and validation scopes on the device.
    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            internal: device.push_error_scope(wgpu::ErrorFilter::Internal),
            memory: device.push_error_scope(wgpu::ErrorFilter::OutOfMemory),
            validation: Some(device.push_error_scope(wgpu::ErrorFilter::Validation)),
        }
    }

    /// Pops the scopes in reverse push order and awaits backend validation.
    pub async fn resolve_async(self) -> Option<wgpu::Error> {
        let validation = self.validation.map(wgpu::ErrorScopeGuard::pop);
        let memory = self.memory.pop();
        let internal = self.internal.pop();
        let validation = match validation {
            Some(validation) => validation.await,
            None => None,
        };
        memory.await.or(validation).or(internal.await)
    }

    /// Resolves native validation without waiting for GPU execution.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn resolve(self) -> Option<wgpu::Error> {
        pollster::block_on(self.resolve_async())
    }
}

pub(super) async fn checked_surface_configuration(
    device: &wgpu::Device,
    errors: &Arc<DeviceErrorState>,
    configure: impl FnOnce(),
) -> Result<bool, GpuError> {
    if errors.is_lost() {
        return Ok(false);
    }
    let scopes = GpuErrorScopes::new(device);
    configure();
    if let Some(error) = scopes.resolve_async().await {
        let error_message = format!("surface configuration failed: {error}");
        if matches!(error, wgpu::Error::OutOfMemory { .. }) {
            errors.request_recovery(error_message);
            return Ok(false);
        }
        errors.report_error(error_message.as_str());
        return Err(GpuError(error_message));
    }
    #[cfg(not(target_arch = "wasm32"))]
    if !errors.is_lost() {
        match catch_unwind(AssertUnwindSafe(|| device.poll(wgpu::PollType::Poll))) {
            Ok(result) => {
                result.map_err(gpu_error)?;
            }
            Err(_) if errors.is_lost() => return Ok(false),
            Err(_) => {
                return Err(gpu_error(
                    "device polling failed after surface configuration",
                ));
            }
        }
    }
    Ok(!errors.is_lost())
}

#[test]
fn explicit_destruction_does_not_turn_a_pending_diagnostic_into_recovery() {
    use std::sync::atomic::AtomicBool;
    let errors = Arc::new(DeviceErrorState::default());
    errors.report_error("validation failure");
    errors.report_loss(wgpu::DeviceLostReason::Destroyed, "explicit destroy");
    let delivered = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&delivered);
    let _wake = errors.attach(Arc::new(move |_, _, _| {
        observed.store(true, Ordering::Release)
    }));
    assert!(errors.is_lost());
    assert!(errors.is_destroyed());
    assert_eq!(errors.latest().as_deref(), Some("validation failure"));
    assert!(!delivered.load(Ordering::Acquire));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn poisoned_error_state_still_records_device_loss() {
    let errors = Arc::new(DeviceErrorState::default());
    let poison = Arc::clone(&errors);
    assert!(
        std::thread::spawn(move || {
            let _status = poison.status.lock().unwrap();
            panic!("poison the device status lock");
        })
        .join()
        .is_err()
    );
    errors.report_error("validation failure");
    assert_eq!(errors.latest().as_deref(), Some("validation failure"));
    errors.report_loss(wgpu::DeviceLostReason::Unknown, "lost after poisoning");
    assert!(errors.is_lost());
    assert!(errors.latest().unwrap().ends_with("lost after poisoning"));
}

/// The engine supplies an associated instance, adapter, device and queue. Forward the
/// device's callbacks to `errors`; installing Fret does not replace engine callbacks.
#[derive(Debug)]
#[non_exhaustive]
pub struct SharedGpuConfig {
    /// Instance used to create compatible presentation surfaces.
    pub instance: wgpu::Instance,
    /// Adapter from which the shared device was requested.
    pub adapter: wgpu::Adapter,
    /// Host device used to allocate UI rendering resources.
    pub device: wgpu::Device,
    /// Submission queue paired with the shared device.
    pub queue: wgpu::Queue,
    /// Features the shared device must already enable.
    pub required_features: wgpu::Features,
    /// Device limits required by the host integration.
    pub required_limits: wgpu::Limits,
    /// Shared observer to which the device owner forwards errors and loss.
    pub errors: Arc<DeviceErrorState>,
}

#[derive(Clone, Debug, Default)]
pub struct GpuRequirements {
    features: wgpu::Features,
    limits: wgpu::Limits,
}

impl GpuRequirements {
    pub fn validate(&self, device: &wgpu::Device) -> Result<(), GpuError> {
        if !device.features().contains(self.features) || !self.limits.check_limits(&device.limits())
        {
            return Err(gpu_error(
                "shared device does not provide the required features and limits",
            ));
        }
        Ok(())
    }

    #[cfg(any(not(target_arch = "wasm32"), test))]
    fn descriptor(
        &self,
        backend: wgpu::Backend,
        adapter_limits: &wgpu::Limits,
        available: wgpu::Features,
    ) -> wgpu::DeviceDescriptor<'static> {
        let mut limits = self.limits.clone().or_worse_values_from(adapter_limits);
        if backend == wgpu::Backend::Dx12 {
            // DX12 allocates this descriptor heap up front. Fret does not need
            // the default million live bindings on a standalone device.
            limits.max_non_sampler_bindings = limits.max_non_sampler_bindings.min(65_536);
        }
        wgpu::DeviceDescriptor {
            // Allow the host to attach a device-local cache before the first prepare.
            required_features: self.features | (available & wgpu::Features::PIPELINE_CACHE),
            required_limits: limits,
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }
    }
}

impl SharedGpuConfig {
    /// Supplies the engine's GPU and its device error observer.
    pub fn new(
        instance: wgpu::Instance,
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        errors: Arc<DeviceErrorState>,
    ) -> Self {
        let GpuRequirements { features, limits } = GpuRequirements::default();
        let limits = limits.or_worse_values_from(&adapter.limits());
        Self {
            instance,
            adapter,
            device,
            queue,
            required_features: features,
            required_limits: limits,
            errors,
        }
    }

    /// Requires features and limits on both the initial and any replacement device.
    #[must_use]
    pub fn with_requirements(mut self, features: wgpu::Features, limits: wgpu::Limits) -> Self {
        self.required_features = features;
        self.required_limits = limits;
        self
    }

    /// Copies the required feature set and limits for device validation.
    pub fn requirements(&self) -> GpuRequirements {
        GpuRequirements {
            features: self.required_features,
            limits: self.required_limits.clone(),
        }
    }
}

/// Determines who supplies the graphics device and its startup handles.
#[derive(Debug)]
pub enum GpuOwnership {
    /// The driver requests a device meeting the supplied requirements.
    Owned(GpuRequirements),
    /// The embedding host supplies an existing device and queue.
    External {
        /// Capabilities required across device generations.
        requirements: GpuRequirements,
        /// Handles awaiting installation or retained for a later resume.
        startup: Option<Box<SharedGpuConfig>>,
    },
}

impl Default for GpuOwnership {
    fn default() -> Self {
        Self::Owned(GpuRequirements::default())
    }
}

impl GpuOwnership {
    /// Validates the host device before retaining its startup configuration.
    pub fn external(config: SharedGpuConfig) -> Result<Self, GpuError> {
        let requirements = config.requirements();
        requirements.validate(&config.device)?;
        Ok(Self::External {
            requirements,
            startup: Some(Box::new(config)),
        })
    }

    /// Creates a driver instance or clones the available external startup instance.
    pub fn initial_instance(&self) -> Option<wgpu::Instance> {
        match self {
            Self::Owned(_) => Some(wgpu::Instance::new(
                wgpu::InstanceDescriptor::new_without_display_handle_from_env(),
            )),
            Self::External { startup, .. } => Some(startup.as_ref()?.instance.clone()),
        }
    }

    /// Borrows the external device's error observer before installation, if available.
    pub fn startup_errors(&self) -> Option<&Arc<DeviceErrorState>> {
        match self {
            Self::Owned(_) => None,
            Self::External { startup, .. } => Some(&startup.as_ref()?.errors),
        }
    }

    /// Saves current device handles for reuse on resume under external ownership.
    pub fn retain_external_device(&mut self, instance: &wgpu::Instance, gpu: &SharedGpuContext) {
        if let Self::External {
            requirements,
            startup,
        } = self
        {
            *startup = Some(Box::new(SharedGpuConfig {
                instance: instance.clone(),
                adapter: gpu.adapter.clone(),
                device: gpu.device.clone(),
                queue: gpu.queue.clone(),
                required_features: requirements.features,
                required_limits: requirements.limits.clone(),
                errors: Arc::clone(&gpu.errors),
            }));
        }
    }
}

/// Device, renderer, and retained GPU uploads for presentation on a shared queue.
///
/// Apply retained uploads before preparing the frame. Use [`Self::sync_uploads_async`]
/// on browser WebGPU and [`Self::sync_uploads`] for synchronous native validation.
///
/// ```compile_fail,E0432
/// use fret_driver::surface::GpuTextureCache;
/// ```
#[derive(Debug)]
pub struct SharedGpuContext {
    wake: Option<DeviceWakeSubscription>,
    /// Reusable, 512-byte-aligned uploads owned by this device generation.
    pub staging: StagingRing,
    /// Device backing the renderer, queue, and synchronized textures.
    pub device: wgpu::Device,
    /// Queue used for texture uploads and frame submission.
    pub queue: wgpu::Queue,
    /// UI renderer for this device and its shared attachments.
    pub renderer: WgpuUiRenderer,
    /// Device-scoped validation and loss observation.
    pub errors: Arc<DeviceErrorState>,
    /// Adapter used to initialize the device and select surface formats.
    pub adapter: wgpu::Adapter,
    /// Presentation submission state for native windows sharing this context.
    pub submissions: WindowSubmissions,
    textures: GpuTextureCache,
}

pub use fret_wgpu::GpuStartupObserver;

/// Submission state shared by the windows using one context.
#[derive(Debug, Default)]
pub struct WindowSubmissions {
    count: u64,
    pub(super) startup: Option<Arc<dyn GpuStartupObserver>>,
}

#[test]
fn window_submissions_remain_unwind_safe() {
    fn assert_unwind_safe<T: std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    assert_unwind_safe::<WindowSubmissions>();
}

impl WindowSubmissions {
    /// Borrows the startup observer until the first UI frame is presented.
    pub fn startup_observer(&self) -> Option<&Arc<dyn GpuStartupObserver>> {
        self.startup.as_ref()
    }

    /// Ends startup observation after a successful UI present. Clear frames do not qualify.
    pub fn note_presented(&mut self) {
        self.startup = None;
    }

    /// Submits a completed frame to the device's queue and returns its submission receipt.
    pub fn submit(
        &mut self,
        queue: &wgpu::Queue,
        frame: wgpu::CommandBuffer,
    ) -> fret_wgpu::SubmissionReceipt {
        let observer = self.startup.as_ref().filter(|_| self.count == 0);
        if let Some(observer) = &observer {
            observer.submit_started();
        }
        let receipt = fret_wgpu::SubmissionReceipt::from_submit(queue.submit([frame]));
        if let Some(observer) = observer {
            observer.submit_finished();
        }
        self.count += 1;
        receipt
    }
}

impl SharedGpuContext {
    /// Registers this context's event-loop wake alongside any other device observers.
    pub fn set_error_wake(&mut self, wake: Arc<DeviceWake>) {
        self.wake = None;
        self.wake = Some(self.errors.attach(wake));
    }

    /// Drives staging remaps and completion callbacks. An unusable ring retires its device.
    pub fn recall_staging(&mut self) -> bool {
        if !self.errors.is_lost() && self.staging.recall().is_err() {
            self.errors.request_recovery("staging ring device lost");
        }
        if self.errors.is_lost() {
            self.staging.mark_device_lost();
            return false;
        }
        true
    }

    /// Publishes new texture views and queues changed pixels before frame preparation.
    /// Use [`Self::sync_uploads_async`] when the backend validates views asynchronously.
    pub fn sync_uploads(&mut self, uploads: &TextureUploads) -> Result<(), TextureUploadError> {
        self.textures.sync(
            uploads,
            &self.device,
            &self.queue,
            &mut self.renderer,
            |error| self.errors.report_error(error.to_string()),
        )
    }

    /// Replays retained uploads, awaiting view validation on browser WebGPU.
    pub async fn sync_uploads_async(
        &mut self,
        uploads: &TextureUploads,
    ) -> Result<(), TextureUploadError> {
        self.textures
            .sync_async(
                uploads,
                &self.device,
                &self.queue,
                &mut self.renderer,
                |error| self.errors.report_error(error.to_string()),
            )
            .await
    }

    /// Requests a native device meeting the requirements and optional surface constraint.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn request(
        instance: &wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
        requirements: &GpuRequirements,
        prefer_hardware: bool,
    ) -> Result<Self, GpuError> {
        Self::request_observed(instance, surface, requirements, prefer_hardware, None)
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Requests a compatible native device with optional host startup notifications.
    pub fn request_observed(
        instance: &wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
        requirements: &GpuRequirements,
        prefer_hardware: bool,
        observer: Option<&dyn GpuStartupObserver>,
    ) -> Result<Self, GpuError> {
        let class = if prefer_hardware {
            AdapterClass::HardwareOnly
        } else {
            AdapterClass::HardwareThenSoftware
        };
        Self::request_observed_class(instance, surface, requirements, class, observer)
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Requests a compatible software native device without re-probing hardware adapters.
    pub fn request_software_observed(
        instance: &wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
        requirements: &GpuRequirements,
        observer: Option<&dyn GpuStartupObserver>,
    ) -> Result<Self, GpuError> {
        Self::request_observed_class(
            instance,
            surface,
            requirements,
            AdapterClass::SoftwareOnly,
            observer,
        )
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn request_observed_class(
        instance: &wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
        requirements: &GpuRequirements,
        class: AdapterClass,
        observer: Option<&dyn GpuStartupObserver>,
    ) -> Result<Self, GpuError> {
        let mut error = gpu_error(match class {
            AdapterClass::HardwareOnly => NO_HARDWARE_ADAPTER_MSG,
            AdapterClass::SoftwareOnly | AdapterClass::HardwareThenSoftware => {
                NO_COMPATIBLE_ADAPTER_MSG
            }
        });
        #[cfg(target_os = "windows")]
        {
            // Probe each backend at most once, stopping at the first usable device.
            // Hardware on any backend still takes precedence over software DX12.
            let mut software = Vec::new();
            use wgpu::Backends;
            for backends in [
                Backends::DX12,
                Backends::VULKAN,
                Backends::all() - (Backends::DX12 | Backends::VULKAN),
            ] {
                for adapter in pollster::block_on(instance.enumerate_adapters(backends)) {
                    let info = adapter.get_info();
                    if is_software_adapter(&info) {
                        if class != AdapterClass::HardwareOnly {
                            software.push((adapter, info.backend));
                        }
                        continue;
                    }
                    if class == AdapterClass::SoftwareOnly {
                        continue;
                    }
                    if surface.is_some_and(|surface| !adapter.is_surface_supported(surface)) {
                        continue;
                    }
                    match Self::request_device(adapter, info.backend, requirements, observer) {
                        Ok(gpu) => return Ok(gpu),
                        Err(failed) => error = failed,
                    }
                }
            }
            for (adapter, backend) in software {
                if surface.is_some_and(|surface| !adapter.is_surface_supported(surface)) {
                    continue;
                }
                match Self::request_device(adapter, backend, requirements, observer) {
                    Ok(gpu) => return Ok(gpu),
                    Err(failed) => error = failed,
                }
            }
            Err(error)
        }
        #[cfg(not(target_os = "windows"))]
        {
            // Enumerate all adapters exposed by this instance so a failing primary hardware
            // adapter falls through to secondary hardware and (when allowed) software adapters.
            // Hardware and software are partitioned separately so hardware always outranks CPU
            // adapters; preserve driver order among hardware when no power preference is set
            // and `HardwareThenSoftware` is requested, while still honoring `WGPU_POWER_PREF`.
            let power_preference = default_power_preference(
                wgpu::PowerPreference::from_env(),
                class == AdapterClass::HardwareOnly,
            );
            let mut hardware = Vec::new();
            let mut software = Vec::new();
            for adapter in pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all())) {
                let info = adapter.get_info();
                if surface.is_some_and(|surface| !adapter.is_surface_supported(surface)) {
                    continue;
                }
                if is_software_adapter(&info) {
                    if class != AdapterClass::HardwareOnly {
                        software.push((adapter, info.backend));
                    }
                } else if class != AdapterClass::SoftwareOnly {
                    hardware.push((adapter, info.backend, info.device_type));
                }
            }
            sort_hardware_adapters(&mut hardware, power_preference);
            for (adapter, backend, _) in hardware {
                match Self::request_device(adapter, backend, requirements, observer) {
                    Ok(gpu) => return Ok(gpu),
                    Err(failed) => error = failed,
                }
            }
            for (adapter, backend) in software {
                match Self::request_device(adapter, backend, requirements, observer) {
                    Ok(gpu) => return Ok(gpu),
                    Err(failed) => error = failed,
                }
            }
            Err(error)
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn request_device(
        adapter: wgpu::Adapter,
        backend: wgpu::Backend,
        requirements: &GpuRequirements,
        observer: Option<&dyn GpuStartupObserver>,
    ) -> Result<Self, GpuError> {
        let descriptor = requirements.descriptor(backend, &adapter.limits(), adapter.features());
        let (device, queue) =
            pollster::block_on(adapter.request_device(&descriptor)).map_err(gpu_error)?;
        let errors = Arc::new(DeviceErrorState::default());
        errors.install(&device);
        if let Some(observer) = observer {
            observer.renderer_started();
        }
        Self::from_device(adapter, device, queue, errors)?
            .ok_or_else(|| gpu_error("device lost before renderer initialization"))
    }

    /// Builds renderer state on a shared device, returning `None` if it is already lost.
    pub fn from_shared(config: &SharedGpuConfig) -> Result<Option<Self>, GpuError> {
        Self::from_device(
            config.adapter.clone(),
            config.device.clone(),
            config.queue.clone(),
            Arc::clone(&config.errors),
        )
    }

    fn from_device(
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        errors: Arc<DeviceErrorState>,
    ) -> Result<Option<Self>, GpuError> {
        let Some(mut renderer) = errors
            .if_live(|| WgpuUiRenderer::new(&device, &adapter))
            .transpose()
            .map_err(gpu_error)?
        else {
            return Ok(None);
        };
        renderer.set_gamma(GammaParams::platform_default());
        Ok(Some(Self {
            staging: StagingRing::new(&device),
            renderer,
            device,
            queue,
            adapter,
            errors,
            submissions: WindowSubmissions::default(),
            textures: Default::default(),
            wake: None,
        }))
    }

    /// Tries to install an optional cache for subsequent pipeline compilation.
    ///
    /// Use [WgpuUiRenderer::create_pipeline_cache] on the supplied renderer and create
    /// a fresh handle on its device. Only reuse compatible serialized bytes across
    /// rebuilds. Return `None` to decline. The factory runs inside this device's error
    /// scopes and must not intercept creation errors or return an unvalidated handle
    /// created outside the callback.
    ///
    /// Unsupported devices skip the factory. A declined, invalid or foreign cache
    /// leaves the previous cache (if any) intact. Device loss is reported separately
    /// through [DeviceErrorState] for normal recovery.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn install_pipeline_cache(
        &mut self,
        create: impl FnOnce(&wgpu::Adapter, &WgpuUiRenderer) -> Option<fret_wgpu::RendererPipelineCache>,
    ) -> bool {
        if !self
            .device
            .features()
            .contains(wgpu::Features::PIPELINE_CACHE)
        {
            return false;
        }
        let cache = self.validated_cache_candidate(|| create(&self.adapter, &self.renderer));
        cache.is_some_and(|cache| self.renderer.set_pipeline_cache(Some(cache)).is_ok())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn validated_cache_candidate<T>(&self, create: impl FnOnce() -> Option<T>) -> Option<T> {
        if self.errors.is_lost() {
            return None;
        }
        let scopes = GpuErrorScopes::new(&self.device);
        let candidate = create();
        // wgpu may return a handle even on failure. Resolve even for a declined
        // candidate so optional cache errors never escape into frame validation.
        if scopes.resolve().is_some() || self.errors.is_lost() {
            return None;
        }
        candidate
    }

    /// Snapshots the attached cache after compilation, when supported by the backend.
    /// Persist these opaque bytes in the application, scoped to the matching adapter and driver.
    pub fn pipeline_cache_data(&self) -> Option<Vec<u8>> {
        self.renderer.pipeline_cache()?.as_wgpu().get_data()
    }

    /// Borrows the adapter used to check surface compatibility and capabilities.
    pub fn adapter(&self) -> &wgpu::Adapter {
        &self.adapter
    }

    /// Number of native window submissions made by the host on this device.
    pub fn window_submissions(&self) -> u64 {
        self.submissions.count
    }
}

#[cfg(not(target_arch = "wasm32"))]
const NO_COMPATIBLE_ADAPTER_MSG: &str = "no compatible graphics adapter";
#[cfg(not(target_arch = "wasm32"))]
const NO_HARDWARE_ADAPTER_MSG: &str = "no compatible hardware adapter";

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AdapterClass {
    HardwareOnly,
    SoftwareOnly,
    HardwareThenSoftware,
}

#[cfg(any(not(target_os = "windows"), test))]
#[cfg(not(target_arch = "wasm32"))]
fn default_power_preference(
    env_pref: Option<wgpu::PowerPreference>,
    prefer_low_power: bool,
) -> wgpu::PowerPreference {
    env_pref.unwrap_or(if prefer_low_power {
        wgpu::PowerPreference::LowPower
    } else {
        wgpu::PowerPreference::None
    })
}

#[cfg(any(not(target_os = "windows"), test))]
#[cfg(not(target_arch = "wasm32"))]
fn hardware_adapter_rank(
    device_type: wgpu::DeviceType,
    power_preference: wgpu::PowerPreference,
) -> u8 {
    match power_preference {
        wgpu::PowerPreference::LowPower => match device_type {
            wgpu::DeviceType::IntegratedGpu => 1,
            wgpu::DeviceType::DiscreteGpu => 2,
            wgpu::DeviceType::Other => 3,
            wgpu::DeviceType::VirtualGpu => 4,
            wgpu::DeviceType::Cpu => 5,
        },
        wgpu::PowerPreference::HighPerformance => match device_type {
            wgpu::DeviceType::DiscreteGpu => 1,
            wgpu::DeviceType::IntegratedGpu => 2,
            wgpu::DeviceType::Other => 3,
            wgpu::DeviceType::VirtualGpu => 4,
            wgpu::DeviceType::Cpu => 5,
        },
        wgpu::PowerPreference::None => 0,
    }
}

#[cfg(any(not(target_os = "windows"), test))]
#[cfg(not(target_arch = "wasm32"))]
fn sort_hardware_adapters<A>(
    hardware: &mut [(A, wgpu::Backend, wgpu::DeviceType)],
    power_preference: wgpu::PowerPreference,
) {
    if power_preference != wgpu::PowerPreference::None {
        hardware.sort_by_key(|(_, _, device_type)| {
            hardware_adapter_rank(*device_type, power_preference)
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn is_software_adapter(info: &wgpu::AdapterInfo) -> bool {
    info.device_type == wgpu::DeviceType::Cpu || (info.vendor, info.device) == (0x1414, 0x008c)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn hardware_adapter_sorting_respects_power_preference_and_preserves_none_order() {
    let mut low = vec![
        (
            "discrete",
            wgpu::Backend::Vulkan,
            wgpu::DeviceType::DiscreteGpu,
        ),
        (
            "integrated",
            wgpu::Backend::Vulkan,
            wgpu::DeviceType::IntegratedGpu,
        ),
        (
            "virtual",
            wgpu::Backend::Vulkan,
            wgpu::DeviceType::VirtualGpu,
        ),
    ];
    sort_hardware_adapters(&mut low, wgpu::PowerPreference::LowPower);
    assert_eq!(
        low.iter().map(|(n, _, _)| *n).collect::<Vec<_>>(),
        vec!["integrated", "discrete", "virtual"]
    );

    let mut high = vec![
        (
            "integrated",
            wgpu::Backend::Vulkan,
            wgpu::DeviceType::IntegratedGpu,
        ),
        (
            "discrete",
            wgpu::Backend::Vulkan,
            wgpu::DeviceType::DiscreteGpu,
        ),
    ];
    sort_hardware_adapters(&mut high, wgpu::PowerPreference::HighPerformance);
    assert_eq!(
        high.iter().map(|(n, _, _)| *n).collect::<Vec<_>>(),
        vec!["discrete", "integrated"]
    );

    let mut none = vec![
        (
            "virtual",
            wgpu::Backend::Vulkan,
            wgpu::DeviceType::VirtualGpu,
        ),
        (
            "discrete",
            wgpu::Backend::Vulkan,
            wgpu::DeviceType::DiscreteGpu,
        ),
    ];
    sort_hardware_adapters(&mut none, wgpu::PowerPreference::None);
    assert_eq!(
        none.iter().map(|(n, _, _)| *n).collect::<Vec<_>>(),
        vec!["virtual", "discrete"]
    );
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn default_power_preference_preserves_none_and_honors_env() {
    assert_eq!(
        default_power_preference(None, true),
        wgpu::PowerPreference::LowPower
    );
    assert_eq!(
        default_power_preference(None, false),
        wgpu::PowerPreference::None
    );
    assert_eq!(
        default_power_preference(Some(wgpu::PowerPreference::HighPerformance), true),
        wgpu::PowerPreference::HighPerformance
    );
    assert_eq!(
        default_power_preference(Some(wgpu::PowerPreference::None), true),
        wgpu::PowerPreference::None
    );
}

#[cfg(test)]
#[test]
fn standalone_device_caps_the_dx12_heap_only() {
    let requirements = GpuRequirements::default();
    let dx12 = requirements.descriptor(
        wgpu::Backend::Dx12,
        &wgpu::Limits::defaults(),
        wgpu::Features::empty(),
    );
    assert_eq!(dx12.required_limits.max_non_sampler_bindings, 65_536);
    assert!(matches!(dx12.memory_hints, wgpu::MemoryHints::MemoryUsage));
    assert_eq!(
        requirements
            .descriptor(
                wgpu::Backend::Vulkan,
                &wgpu::Limits::defaults(),
                wgpu::Features::empty()
            )
            .required_limits,
        requirements.limits
    );
}

#[cfg(test)]
#[test]
fn standalone_device_clamps_mobile_limits_before_request() {
    let cap = wgpu::Limits {
        max_storage_buffers_per_shader_stage: 3,
        max_color_attachments: 3,
        max_texture_dimension_2d: 4096,
        min_uniform_buffer_offset_alignment: 512,
        ..Default::default()
    };
    let descriptor =
        GpuRequirements::default().descriptor(wgpu::Backend::Vulkan, &cap, wgpu::Features::empty());
    assert_eq!(descriptor.required_limits, cap);
}

#[cfg(test)]
#[test]
fn standalone_device_requests_only_supported_pipeline_caching() {
    use wgpu::Features;
    let requirements = GpuRequirements {
        features: Features::TIMESTAMP_QUERY,
        ..Default::default()
    };
    for cache in [Features::empty(), Features::PIPELINE_CACHE] {
        let available = requirements.features | Features::SHADER_F16 | cache;
        let descriptor =
            requirements.descriptor(wgpu::Backend::Vulkan, &wgpu::Limits::defaults(), available);
        assert_eq!(descriptor.required_features, requirements.features | cache);
    }
}

/// Maximum retries allowed before a stable period resets the recovery budget.
pub const GPU_RECOVERY_ATTEMPTS: u8 = 4;
/// Delay before the first recovery attempt, doubled after each attempt.
pub const GPU_RETRY_DELAY: Duration = Duration::from_millis(250);
/// Uptime after recovery required to replenish the retry budget on the next loss.
pub const GPU_STABLE_PERIOD: Duration = Duration::from_secs(10);

#[cfg(all(test, not(target_arch = "wasm32")))]
mod error_scope_tests {
    use super::*;

    // `--features wgpu/noop` runs these tests without a physical adapter.
    fn adapter() -> Option<(wgpu::Instance, wgpu::Adapter)> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        let noop = wgpu::Instance::enabled_backend_features().contains(wgpu::Backends::NOOP);
        if noop {
            desc.backends = wgpu::Backends::NOOP;
            desc.backend_options.noop = wgpu::NoopBackendOptions::enabled();
        }
        let instance = wgpu::Instance::new(desc);
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            assert!(!noop, "the enabled NOOP backend must provide an adapter");
            eprintln!("Skipping scope test because no headless GPU adapter is available");
            return None;
        };
        Some((instance, adapter))
    }

    fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let (_, adapter) = adapter()?;
        Some(pollster::block_on(adapter.request_device(&Default::default())).unwrap())
    }

    #[derive(Debug, Default)]
    struct StartupEvents(AtomicU8);

    impl GpuStartupObserver for StartupEvents {
        fn renderer_started(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        fn submit_started(&self) {
            self.0.fetch_add(2, Ordering::Relaxed);
        }
        fn submit_finished(&self) {
            self.0.fetch_add(4, Ordering::Relaxed);
        }
    }

    #[test]
    fn unsupported_device_skips_cache_factory_and_export() {
        let Some((instance, adapter)) = adapter() else {
            return;
        };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let config = SharedGpuConfig::new(instance, adapter, device, queue, Arc::default());
        let mut gpu = SharedGpuContext::from_shared(&config).unwrap().unwrap();
        assert!(!gpu.install_pipeline_cache(|_, _| panic!("feature not enabled")));
        assert!(gpu.pipeline_cache_data().is_none());
    }

    #[test]
    fn invalid_cache_candidate_does_not_poison_prepare_or_rendering() {
        use super::super::lifecycle_tests::render_and_readback;
        use fret_render::{Color, DrawList, Rect};

        let instance = wgpu::Instance::default();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            return;
        };
        let features = adapter.features() & wgpu::Features::PIPELINE_CACHE;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: features,
            ..Default::default()
        }))
        .unwrap();
        let config = SharedGpuConfig::new(instance, adapter, device, queue, Arc::default());
        let mut gpu = SharedGpuContext::from_shared(&config).unwrap().unwrap();
        let outer = GpuErrorScopes::new(&gpu.device);
        // Native cache creation requires unsafe code. Exercise the same publication
        // gate with a safe wgpu constructor that also returns a handle on validation failure.
        let device = gpu.device.clone();
        let invalid = || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 4,
                usage: wgpu::BufferUsages::empty(),
                mapped_at_creation: false,
            })
        };
        assert!(gpu.validated_cache_candidate(|| Some(invalid())).is_none());
        let mut called = false;
        assert!(!gpu.install_pipeline_cache(|_, _| {
            called = true;
            let _ = invalid();
            None
        }));
        assert_eq!(called, !features.is_empty());
        assert!(gpu.renderer.pipeline_cache().is_none());
        assert!(outer.resolve().is_none());

        let scopes = GpuErrorScopes::new(&gpu.device);
        let mut list = DrawList::new();
        list.push_quad(
            Rect::new(0., 0., 4., 4.),
            Color::WHITE,
            Default::default(),
            1.,
            Default::default(),
        );
        let mut pass = gpu.renderer.create_pass_state();
        let pixels = render_and_readback(&mut gpu, &mut pass, &list);
        assert_eq!(&pixels[..4], &[255; 4]);
        assert!(scopes.resolve().is_none());
        assert!(!gpu.errors.is_lost());
        assert!(
            gpu.validated_cache_candidate(|| {
                gpu.errors.report_loss(
                    wgpu::DeviceLostReason::Unknown,
                    "lost during cache creation",
                );
                Some(())
            })
            .is_none()
        );
        assert!(gpu.errors.needs_recovery());
    }

    #[test]
    fn startup_observer_survives_clear_and_post_submit_loss_until_ui_present() {
        let Some((instance, adapter)) = adapter() else {
            return;
        };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let config = SharedGpuConfig::new(instance, adapter, device, queue, Arc::default());
        let mut runtime =
            super::super::SurfaceRuntime::with_gpu(GpuOwnership::external(config).unwrap());
        let events = Arc::new(StartupEvents::default());
        runtime.observe_gpu_startup(events.clone());
        let GpuOwnership::External { startup, .. } = &mut runtime.gpu_ownership else {
            unreachable!()
        };
        let config = startup.take().unwrap();
        assert!(runtime.ensure_gpu(None, false).is_err());
        runtime.gpu_ownership = GpuOwnership::external(*config).unwrap();
        assert!(runtime.ensure_gpu(None, false).unwrap());
        assert_eq!(events.0.load(Ordering::Relaxed), 1);
        runtime.release_gpu(true);
        let GpuOwnership::External {
            startup: Some(config),
            ..
        } = &runtime.gpu_ownership
        else {
            unreachable!()
        };
        runtime.install_gpu(SharedGpuContext::from_shared(config).unwrap().unwrap());
        for _ in 0..2 {
            let gpu = runtime.gpu.as_mut().unwrap();
            let buffer = gpu
                .device
                .create_command_encoder(&Default::default())
                .finish();
            gpu.submissions.submit(&gpu.queue, buffer);
            assert_eq!(events.0.load(Ordering::Relaxed), 7);
        }
        // A clear and a UI submission lost before present must both retain observation.
        assert!(
            runtime
                .gpu
                .as_ref()
                .unwrap()
                .submissions
                .startup_observer()
                .is_some()
        );
        runtime
            .gpu
            .as_ref()
            .unwrap()
            .errors
            .report_loss(wgpu::DeviceLostReason::Unknown, "lost before present");
        runtime.release_gpu(false);
        assert!(runtime.startup.is_some());
        let (instance, adapter) = self::adapter().unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let replacement =
            SharedGpuConfig::new(instance.clone(), adapter, device, queue, Arc::default());
        runtime.instance = Some(instance);
        runtime.gpu_ownership = GpuOwnership::external(replacement).unwrap();
        assert!(runtime.ensure_gpu(None, false).unwrap());
        let gpu = runtime.gpu.as_mut().unwrap();
        let buffer = gpu
            .device
            .create_command_encoder(&Default::default())
            .finish();
        gpu.submissions.submit(&gpu.queue, buffer);
        assert_eq!(events.0.load(Ordering::Relaxed), 14);
        assert!(gpu.submissions.startup_observer().is_some());
        gpu.submissions.note_presented();
        runtime.release_gpu(false);
        assert!(runtime.startup.is_none());
    }

    #[test]
    fn unresolved_scopes_drop_in_stack_order() {
        let Some((device, _queue)) = device() else {
            return;
        };
        let outer = device.push_error_scope(wgpu::ErrorFilter::Validation);
        drop(GpuErrorScopes::new(&device));
        assert!(GpuErrorScopes::new(&device).resolve().is_none());
        assert!(pollster::block_on(outer.pop()).is_none());
    }

    #[test]
    fn unresolved_scopes_can_drop_after_device_loss() {
        // wgpu delivers destruction callbacks while maintaining the device's queue.
        let Some((device, _queue)) = device() else {
            return;
        };
        let errors = Arc::new(DeviceErrorState::default());
        errors.install(&device);
        let scopes = GpuErrorScopes::new(&device);
        device.destroy();
        device.poll(wgpu::PollType::Poll).unwrap();
        assert!(errors.is_lost());
        drop(scopes);
        drop(GpuErrorScopes::new(&device));
    }
}

/// Tracks a lost device's pending retry deadline and bounded exponential backoff.
#[derive(Debug, Default)]
pub struct GpuRecovery {
    pending: Option<(Arc<DeviceErrorState>, Instant)>,
    attempts: u8,
    recovered_at: Option<Instant>,
}

impl GpuRecovery {
    /// Starts recovery, resetting the attempt count after a sufficiently stable interval.
    pub fn begin(
        &mut self,
        device: Arc<DeviceErrorState>,
        now: Instant,
        reason: &str,
    ) -> Result<(), GpuError> {
        if self
            .recovered_at
            .take()
            .is_some_and(|at| now.saturating_duration_since(at) >= GPU_STABLE_PERIOD)
        {
            self.attempts = 0;
        }
        self.schedule(device, now, reason)
    }

    /// Schedules a retry unless the device was destroyed, failing if the budget is exhausted.
    pub fn schedule(
        &mut self,
        device: Arc<DeviceErrorState>,
        now: Instant,
        reason: &str,
    ) -> Result<(), GpuError> {
        if device.is_destroyed() {
            return Ok(());
        }
        if self.attempts == GPU_RECOVERY_ATTEMPTS {
            return Err(gpu_error(format!(
                "GPU recovery exhausted after {GPU_RECOVERY_ATTEMPTS} attempts: {reason}"
            )));
        }
        self.pending = Some((device, now + GPU_RETRY_DELAY * (1 << self.attempts)));
        Ok(())
    }

    /// Returns the pending retry instant, ignoring intentionally destroyed devices.
    pub fn deadline(&self) -> Option<Instant> {
        self.pending
            .as_ref()
            .filter(|(device, _)| !device.is_destroyed())
            .map(|(_, at)| *at)
    }

    /// Takes a due retry. Only attempts for devices that have not been destroyed count.
    pub fn take_due(&mut self, now: Instant) -> Option<Arc<DeviceErrorState>> {
        let (device, _) = self
            .pending
            .take_if(|(device, at)| device.is_destroyed() || now >= *at)?;
        if device.is_destroyed() {
            return None;
        }
        self.attempts += 1;
        Some(device)
    }

    /// Records when the replacement device began its stability interval.
    pub fn recovered(&mut self, now: Instant) {
        self.recovered_at = Some(now);
    }
}

/// Borrows the Vello prepass and command encoder for one UI frame.
#[cfg(feature = "vello")]
#[derive(Debug)]
pub struct VectorFrame<'a, 'r> {
    prepass: &'a mut fret_wgpu::VelloPrepass<'r>,
    encoder: &'a mut wgpu::CommandEncoder,
    /// Target surface metrics used for this vector frame.
    pub screen: UiSurface,
    validation: Option<(&'a wgpu::Device, &'a mut Option<wgpu::ErrorScopeGuard>)>,
}

#[cfg(feature = "vello")]
impl<'a, 'r> VectorFrame<'a, 'r> {
    /// Pairs the borrowed vector prepass with the frame's command encoder and target.
    pub fn new(
        prepass: &'a mut fret_wgpu::VelloPrepass<'r>,
        encoder: &'a mut wgpu::CommandEncoder,
        screen: UiSurface,
    ) -> Self {
        Self {
            prepass,
            encoder,
            screen,
            validation: None,
        }
    }

    /// Shares the frame's validation scope with vector operations that require rendering.
    pub fn with_validation(
        mut self,
        device: &'a wgpu::Device,
        scope: &'a mut Option<wgpu::ErrorScopeGuard>,
    ) -> Self {
        self.validation = Some((device, scope));
        self
    }

    /// Draws a cached layer directly into this frame's encoder. Use the returned sampling
    /// rectangle on the `Viewport` or `ExternalTexture` that references `texture`.
    pub fn render(
        &mut self,
        texture: TextureId,
        revision: u64,
        scene: &fret_wgpu::vello_layer::vello_gpu::Scene,
        bindings: &fret_wgpu::vello_layer::vello_gpu::TextureBindings,
        options: fret_wgpu::vello_layer::VelloLayerOptions,
    ) -> Result<UvRect, fret_wgpu::VelloLayerError> {
        let layer = fret_wgpu::VelloLayerId(texture.0);
        if self
            .prepass
            .needs_render(layer, revision, [scene.width(), scene.height()], options)
            && let Some((device, validation)) = &mut self.validation
        {
            validation
                .get_or_insert_with(|| device.push_error_scope(wgpu::ErrorFilter::Validation));
        }
        self.prepass
            .render(self.encoder, layer, revision, scene, bindings, options)?;
        self.prepass
            .uv_rect(layer)
            .ok_or(fret_wgpu::VelloLayerError::Aborted)
    }

    /// Removes a layer and its UI registration when the current frame is submitted.
    #[must_use]
    pub fn remove(&mut self, texture: TextureId) -> bool {
        self.prepass.remove(fret_wgpu::VelloLayerId(texture.0))
    }
}
