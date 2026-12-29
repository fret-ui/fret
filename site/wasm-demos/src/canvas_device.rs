#![forbid(unsafe_code)]
use super::error;
use fret_wgpu::WgpuUiRenderer;
use wasm_bindgen::prelude::JsError;
use web_sys::HtmlCanvasElement;

pub(super) async fn create(
    canvas: HtmlCanvasElement,
) -> Result<
    (
        wgpu::Instance,
        wgpu::Surface<'static>,
        wgpu::Adapter,
        wgpu::Device,
        wgpu::Queue,
    ),
    JsError,
> {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::BROWSER_WEBGPU;
    let instance = wgpu::Instance::new(descriptor);
    let surface = instance
        .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
        .map_err(error)?;
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        })
        .await
        .map_err(error)?;
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            required_limits: fret_wgpu::RendererRequirements::for_adapter(&adapter)
                .required_limits(),
            required_features: WgpuUiRenderer::required_features(),
            ..Default::default()
        })
        .await
        .map_err(error)?;
    Ok((instance, surface, adapter, device, queue))
}
