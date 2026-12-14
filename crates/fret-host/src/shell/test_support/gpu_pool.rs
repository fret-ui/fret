//! Process-wide GPU handles for host tests. Renderers, pass states, textures,
//! and driver state belong to the individual tests.

use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

#[derive(Clone)]
pub(crate) struct GpuContext {
    pub(crate) instance: wgpu::Instance,
    pub(crate) adapter: wgpu::Adapter,
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
}

pub(crate) struct GpuPool {
    device_descriptor: fn() -> wgpu::DeviceDescriptor<'static>,
    gpu: OnceLock<Result<GpuContext, wgpu::RequestAdapterError>>,
    noop: OnceLock<GpuContext>,
}

static GPU_LOCK: Mutex<()> = Mutex::new(());

impl GpuPool {
    pub(crate) const fn new(device_descriptor: fn() -> wgpu::DeviceDescriptor<'static>) -> Self {
        Self {
            device_descriptor,
            gpu: OnceLock::new(),
            noop: OnceLock::new(),
        }
    }

    pub(crate) fn shared_gpu(&self) -> Result<GpuContext, &wgpu::RequestAdapterError> {
        self.gpu
            .get_or_init(|| {
                let mut instance =
                    wgpu::InstanceDescriptor::new_without_display_handle().with_env();
                instance.backends.remove(wgpu::Backends::NOOP);
                let gpu = isolated_gpu_with(instance, |_| (self.device_descriptor)())?;
                eprintln!("Host test GPU: {:?}", gpu.adapter.get_info());
                Ok(gpu)
            })
            .as_ref()
            .cloned()
    }

    /// Provides command and resource validation for tests that do not read pixels.
    pub(crate) fn shared_noop_gpu(&self) -> GpuContext {
        self.noop
            .get_or_init(|| {
                isolated_gpu_with(noop_descriptor(), |_| (self.device_descriptor)())
                    .expect("NOOP adapter")
            })
            .clone()
    }
}

pub(crate) fn noop_descriptor() -> wgpu::InstanceDescriptor {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::NOOP;
    descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
    descriptor
}

/// Creates a dedicated device for tests that exercise loss, scopes, or custom requirements.
pub(crate) fn isolated_gpu_with<'a>(
    descriptor: wgpu::InstanceDescriptor,
    describe_device: impl FnOnce(&wgpu::Adapter) -> wgpu::DeviceDescriptor<'a>,
) -> Result<GpuContext, wgpu::RequestAdapterError> {
    let instance = wgpu::Instance::new(descriptor);
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
    let descriptor = describe_device(&adapter);
    let (device, queue) = pollster::block_on(adapter.request_device(&descriptor))
        .unwrap_or_else(|error| panic!("requesting a device on {:?}: {error}", adapter.get_info()));
    Ok(GpuContext {
        instance,
        adapter,
        device,
        queue,
    })
}

/// Serializes blocking polls and scoped validation on shared GPU devices.
pub(crate) fn lock_gpu() -> MutexGuard<'static, ()> {
    GPU_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn wait_for_submission(
    device: &wgpu::Device,
    submission_index: Option<wgpu::SubmissionIndex>,
    timeout: Duration,
) {
    let _guard = lock_gpu();
    device
        .poll(wgpu::PollType::Wait {
            submission_index,
            timeout: Some(timeout),
        })
        .expect("complete host test GPU submission");
}
