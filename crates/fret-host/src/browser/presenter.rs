use web_sys::HtmlCanvasElement;

use crate::HostBackend;
#[cfg(feature = "backend-cpu")]
use crate::{CpuPresentError, CpuPresenter};

/// The presenter selected for a browser canvas. The application drives the frame loop.
#[derive(Debug)]
pub enum BrowserPresenter {
    /// WebGPU resources for a canvas.
    #[cfg(feature = "backend-wgpu")]
    Wgpu {
        /// Canvas presentation surface.
        surface: wgpu::Surface<'static>,
        /// Graphics adapter selected for the surface.
        adapter: wgpu::Adapter,
        /// Logical rendering device.
        device: wgpu::Device,
        /// Submission queue belonging to the device.
        queue: wgpu::Queue,
    },
    /// Canvas2D software presenter.
    #[cfg(feature = "backend-cpu")]
    Cpu(CpuPresenter),
}

/// Browser canvas startup failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BrowserPresentError {
    /// No compatible graphics adapter could be acquired.
    #[cfg(feature = "backend-wgpu")]
    #[error(transparent)]
    Adapter(#[from] wgpu::RequestAdapterError),
    /// WebGPU device creation failed.
    #[cfg(feature = "backend-wgpu")]
    #[error(transparent)]
    Device(#[from] wgpu::RequestDeviceError),
    /// The canvas could not provide a GPU surface.
    #[cfg(feature = "backend-wgpu")]
    #[error(transparent)]
    Surface(#[from] wgpu::CreateSurfaceError),
    /// WebGPU support was omitted at build time.
    #[error("WebGPU presentation requires the backend-wgpu feature")]
    GpuBackendDisabled,
    /// Software presentation was omitted at build time.
    #[error("Canvas2D presentation requires the backend-cpu feature")]
    CpuBackendDisabled,
    /// Software presentation failed.
    #[cfg(feature = "backend-cpu")]
    #[error(transparent)]
    Cpu(#[from] CpuPresentError),
}

impl BrowserPresenter {
    /// Selects an enabled backend on a canvas whose rendering context is still available.
    /// `Auto` prefers WebGPU and falls back to Canvas2D when both features are enabled.
    /// GPU applications configure the returned surface and manage their frame loop.
    pub async fn new(
        canvas: HtmlCanvasElement,
        backend: HostBackend,
    ) -> Result<Self, BrowserPresentError> {
        match backend {
            #[cfg(feature = "backend-cpu")]
            HostBackend::Cpu => Ok(Self::Cpu(CpuPresenter::new(canvas)?)),
            #[cfg(not(feature = "backend-cpu"))]
            HostBackend::Cpu => Err(BrowserPresentError::CpuBackendDisabled),
            #[cfg(feature = "backend-wgpu")]
            HostBackend::Wgpu => Self::webgpu(canvas).await,
            #[cfg(not(feature = "backend-wgpu"))]
            HostBackend::Wgpu => Err(BrowserPresentError::GpuBackendDisabled),
            #[cfg(all(feature = "backend-cpu", feature = "backend-wgpu"))]
            HostBackend::Auto => match Self::webgpu(canvas.clone()).await {
                Ok(presenter) => Ok(presenter),
                Err(_) => Ok(Self::Cpu(CpuPresenter::new(canvas)?)),
            },
            #[cfg(not(feature = "backend-cpu"))]
            HostBackend::Auto => Self::webgpu(canvas).await,
            #[cfg(not(feature = "backend-wgpu"))]
            HostBackend::Auto => Ok(Self::Cpu(CpuPresenter::new(canvas)?)),
        }
    }

    #[cfg(feature = "backend-wgpu")]
    async fn webgpu(canvas: HtmlCanvasElement) -> Result<Self, BrowserPresentError> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::BROWSER_WEBGPU;
        let instance = wgpu::Instance::new(descriptor);
        // Request a device before creating the surface so Canvas2D remains available on failure.
        let adapter = instance.request_adapter(&Default::default()).await?;
        let (device, queue) = adapter.request_device(&Default::default()).await?;
        let surface = instance.create_surface(wgpu::SurfaceTarget::Canvas(canvas))?;
        Ok(Self::Wgpu {
            surface,
            adapter,
            device,
            queue,
        })
    }
}
