//! Process-wide GPU handles for each backend configuration used by the tests.
//! Each test owns its renderer, pass state, and offscreen textures.

use std::sync::OnceLock;

type GpuContext = (wgpu::Adapter, wgpu::Device, wgpu::Queue);

pub(crate) struct GpuPool {
    backends: Option<wgpu::Backends>,
    context: OnceLock<GpuContext>,
}

impl GpuPool {
    pub(crate) const fn new(backends: Option<wgpu::Backends>) -> Self {
        Self {
            backends,
            context: OnceLock::new(),
        }
    }

    pub(crate) fn get(&self) -> GpuContext {
        self.context
            .get_or_init(|| {
                let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
                if let Some(backends) = self.backends {
                    descriptor.backends = backends;
                    descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
                }
                let instance = wgpu::Instance::new(descriptor);
                let adapter = pollster::block_on(instance.request_adapter(&Default::default()))
                    .expect("headless GPU adapter");
                let (device, queue) =
                    pollster::block_on(adapter.request_device(&Default::default()))
                        .expect("headless GPU device");
                (adapter, device, queue)
            })
            .clone()
    }
}
