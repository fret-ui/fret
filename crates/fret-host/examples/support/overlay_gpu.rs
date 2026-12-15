//! Rebuild device-bound resources without replacing the mounted UI or window.
use super::Gpu;
use fret_driver::surface::{DeviceErrorState, DeviceWakeSubscription};
use std::sync::Arc;
use winit::{event_loop::EventLoopProxy, window::Window};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) struct OverlayGpu {
    pub surface: wgpu::Surface<'static>,
    pub config: wgpu::SurfaceConfiguration,
    pub gpu: Gpu,
    pub errors: Arc<DeviceErrorState>,
    _wake: DeviceWakeSubscription,
}

impl OverlayGpu {
    pub fn create(
        window: &Arc<dyn Window>,
        proxy: EventLoopProxy,
        build: impl FnOnce(&wgpu::Adapter, wgpu::TextureFormat) -> Result<Gpu>,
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
        let errors = Arc::new(DeviceErrorState::default());
        errors.install(&gpu.device);
        let wake = errors.attach(Arc::new(move |_, message, lost| {
            eprintln!("GPU: {message}");
            if lost {
                proxy.wake_up();
            }
        }));
        let limit = gpu.device.limits().max_texture_dimension_2d;
        config.width = config.width.min(limit);
        config.height = config.height.min(limit);
        surface.configure(&gpu.device, &config);
        Ok(Self {
            surface,
            config,
            gpu,
            errors,
            _wake: wake,
        })
    }
}
