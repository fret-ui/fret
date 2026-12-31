//! Device resources are disposable. The timeline, view and history live in the host.
use super::DopesheetWeb;
use crate::{
    error,
    present::{CpuPresenter, GpuPresenter},
};
use fret_canvas::{
    CANVAS_CURVE_MATERIAL, CANVAS_SEGMENT_MATERIAL, CURVE_SDF_SHADER_WGSL, CanvasMaterials,
    SEGMENT_SDF_SHADER_WGSL,
};
use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;

#[wasm_bindgen]
pub struct DopesheetCpu {
    presenter: CpuPresenter,
}

#[wasm_bindgen]
impl DopesheetCpu {
    #[wasm_bindgen(constructor)]
    pub fn new(canvas: HtmlCanvasElement) -> Result<Self, JsError> {
        Ok(Self {
            presenter: CpuPresenter::new(canvas)?,
        })
    }
    pub fn activate(&mut self, studio: &mut DopesheetWeb) {
        studio.attach(CanvasMaterials::default());
        self.presenter.invalidate();
    }
    pub fn present(&mut self, studio: &DopesheetWeb) -> Result<bool, JsError> {
        self.presenter.present_frame(studio.frame())?;
        Ok(false)
    }
}

#[wasm_bindgen]
pub struct DopesheetGpu {
    presenter: GpuPresenter,
    materials: CanvasMaterials,
}

#[wasm_bindgen]
impl DopesheetGpu {
    pub async fn create(
        canvas: HtmlCanvasElement,
        on_invalidate: Option<js_sys::Function>,
    ) -> Result<DopesheetGpu, JsError> {
        let mut presenter = GpuPresenter::create_with_wake(canvas, on_invalidate).await?;
        let (device, renderer) = presenter.setup_resources()?;
        let mut materials = CanvasMaterials::default();
        materials.segment = fret_wgpu::register_quad_material(
            device,
            renderer,
            CANVAS_SEGMENT_MATERIAL,
            SEGMENT_SDF_SHADER_WGSL,
        );
        materials.curve = fret_wgpu::register_quad_material(
            device,
            renderer,
            CANVAS_CURVE_MATERIAL,
            CURVE_SDF_SHADER_WGSL,
        );
        if materials.segment.is_none() || materials.curve.is_none() {
            return Err(error("WebGPU timeline materials unavailable"));
        }
        presenter.check_device()?;
        Ok(Self {
            presenter,
            materials,
        })
    }
    pub fn activate(&mut self, studio: &mut DopesheetWeb) -> Result<(), JsError> {
        self.presenter.check_device()?;
        studio.attach(self.materials);
        self.presenter.invalidate();
        Ok(())
    }
    pub fn present(&mut self, studio: &mut DopesheetWeb) -> Result<bool, JsError> {
        if let Some(stats) = self.presenter.present_frame(studio.frame())? {
            studio.draw_calls = Some(stats.draw_calls);
        }
        Ok(self.presenter.needs_retry())
    }
}
