//! Device-local presentation resources. Switching keeps the mounted graph and pixels alive.
use super::{NodeGraphWeb, SPHERE, sphere};
use crate::{
    error,
    present::{CpuPresenter, GpuPresenter},
};
use fret_render::{AlphaMode, ColorTransfer, MaterialId};
use fret_wgpu::{ExternalTextureDesc, TextureSamplerDesc};
use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;

#[wasm_bindgen]
pub struct GraphCpu {
    presenter: CpuPresenter,
    uploaded: u32,
}
#[wasm_bindgen]
impl GraphCpu {
    #[wasm_bindgen(constructor)]
    pub fn new(canvas: HtmlCanvasElement) -> Result<Self, JsError> {
        Ok(Self {
            presenter: CpuPresenter::new(canvas)?,
            uploaded: 0,
        })
    }
    pub fn activate(&mut self, graph: &mut NodeGraphWeb) {
        graph.set_gpu_materials(None, None);
        self.presenter.invalidate();
    }
    pub fn present(&mut self, graph: &NodeGraphWeb) -> Result<bool, JsError> {
        if self.uploaded != graph.sphere.material_rev {
            self.presenter
                .frame
                .register_texture(SPHERE, graph.sphere.texture().map_err(error)?);
            self.uploaded = graph.sphere.material_rev;
        }
        self.presenter.present_frame(graph.frame())?;
        Ok(false)
    }
}

#[wasm_bindgen]
pub struct GraphGpu {
    presenter: GpuPresenter,
    grid: MaterialId,
    wire: MaterialId,
    texture: wgpu::Texture,
    uploaded: u32,
}
#[wasm_bindgen]
impl GraphGpu {
    pub async fn create(
        canvas: HtmlCanvasElement,
        on_invalidate: Option<js_sys::Function>,
    ) -> Result<GraphGpu, JsError> {
        let mut presenter = GpuPresenter::create_with_wake(canvas, on_invalidate).await?;
        let (device, renderer) = presenter.setup_resources()?;
        let grid = fret_wgpu::register_quad_material(
            device,
            renderer,
            fret_graph::GRAPH_GRID_MATERIAL,
            fret_graph::GRAPH_GRID_SHADER_WGSL,
        )
        .ok_or_else(|| error("WebGPU graph grid material unavailable"))?;
        let wire = fret_wgpu::register_quad_material(
            device,
            renderer,
            fret_graph::GRAPH_WIRE_MATERIAL,
            fret_graph::GRAPH_WIRE_SHADER_WGSL,
        )
        .ok_or_else(|| error("WebGPU graph wire material unavailable"))?;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fret:node-graph:ggx-preview"),
            size: wgpu::Extent3d {
                width: sphere::WIDTH,
                height: sphere::HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        renderer
            .register_external_texture_async(
                SPHERE,
                ExternalTextureDesc::from_texture(
                    texture.clone(),
                    ColorTransfer::Linear,
                    AlphaMode::Straight,
                    TextureSamplerDesc::LINEAR,
                ),
            )
            .await
            .map_err(error)?;
        presenter.check_device()?;
        Ok(Self {
            presenter,
            grid,
            wire,
            texture,
            uploaded: 0,
        })
    }
    pub fn activate(&mut self, graph: &mut NodeGraphWeb) -> Result<(), JsError> {
        self.presenter.check_device()?;
        graph.set_gpu_materials(Some(self.grid), Some(self.wire));
        self.presenter.invalidate();
        Ok(())
    }
    pub fn present(&mut self, graph: &NodeGraphWeb) -> Result<bool, JsError> {
        self.presenter.check_device()?;
        if self.uploaded != graph.sphere.material_rev {
            self.presenter.update_texture(SPHERE, |queue| {
                queue.write_texture(
                    self.texture.as_image_copy(),
                    &graph.sphere.rgba,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(sphere::WIDTH * 4),
                        rows_per_image: None,
                    },
                    self.texture.size(),
                )
            });
            self.uploaded = graph.sphere.material_rev;
        }
        self.presenter.present_frame(graph.frame())?;
        Ok(self.presenter.needs_retry())
    }
}
