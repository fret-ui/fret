//! Native `fret-host` window runner and `HostApp` integration supporting both GPU
//! (`fret-wgpu`) and CPU (`fret-cpu`) Liquid Glass materials.

use std::{cell::Cell, rc::Rc};

use fret_base::BaseRuntime;
use fret_core::{
    CursorIcon, CursorResolver, DirtyFlags, InputEvent, NodeId, NodeKind, NodeStyle, UiTree,
    layout::Length,
    paint::{PaintOverlay, PaintOverlayContext},
    text::TextLayoutCache,
};
use fret_data::DataStore;
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_data::frame::SurfaceFrameInput;
#[cfg(feature = "backend-cpu")]
use fret_host::session::SharedCpuContext;
#[cfg(feature = "backend-wgpu")]
use fret_host::session::SharedGpuContext;
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_host::session::{FrameRequests, RedrawPolicy};
use fret_host::{
    AppHost, HostBackend, HostConfig, SurfaceId,
    session::{HostApp, HostedSurface},
};
use fret_render::{DrawList, Rect};

#[cfg(feature = "backend-wgpu")]
use super::scene::LIQUID_GLASS_BACKDROP_PADDING;
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
use super::scene::LIQUID_GLASS_BLUR_RADIUS;
use super::scene::{LiquidGlassScene, MIN_WINDOW_SIZE, WINDOW_SIZE};

pub fn run(backend: HostBackend) -> Result<(), Box<dyn std::error::Error>> {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Percent(100.0);
            style.height = Length::Percent(100.0);
        }),
    );

    let mut config = HostConfig::new("Fret · Liquid Glass", WINDOW_SIZE[0], WINDOW_SIZE[1]);
    config.min_size = Some(MIN_WINDOW_SIZE);
    config.backend = backend;

    let text = create_text_cache();
    let app = LiquidGlassApp::new(root);

    AppHost::new(
        config,
        HostedSurface::new(tree, DataStore::new(), BaseRuntime::default(), root),
    )
    .with_text_cache(text)
    .run(app)?;
    Ok(())
}

pub fn create_text_cache() -> TextLayoutCache {
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    text.register_font_bytes(ttf_noto_sans::BOLD);
    text
}

/// Interactive `HostApp` owning the Liquid Glass showcase state and dual-backend hooks.
pub struct LiquidGlassApp {
    root: NodeId,
    pub scene: LiquidGlassScene,
    active_cursor: Rc<Cell<CursorIcon>>,
    cursor_resolver: Box<CursorResolver<'static>>,
    #[cfg(feature = "backend-wgpu")]
    gpu_target: Option<fret_wgpu::PassTargetKey>,
    #[cfg(feature = "backend-cpu")]
    cpu_material_installed: bool,
    #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
    needs_paint: bool,
}

impl LiquidGlassApp {
    pub fn new(root: NodeId) -> Self {
        let active_cursor = Rc::new(Cell::new(CursorIcon::Default));
        let cursor_cell = Rc::clone(&active_cursor);
        let cursor_resolver: Box<CursorResolver<'static>> =
            Box::new(move |node, _| (node == root).then_some(cursor_cell.get()));
        Self {
            root,
            scene: LiquidGlassScene::new(),
            active_cursor,
            cursor_resolver,
            #[cfg(feature = "backend-wgpu")]
            gpu_target: None,
            #[cfg(feature = "backend-cpu")]
            cpu_material_installed: false,
            #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
            needs_paint: true,
        }
    }

    #[cfg(test)]
    pub fn build_draw_list(
        &mut self,
        bounds: Rect,
        scale_factor: f32,
        text: &mut TextLayoutCache,
        out: &mut DrawList,
    ) {
        self.scene.set_viewport(bounds);
        self.scene.sync_text(text, scale_factor);
        self.scene.build_draw_list(bounds, 1.0, out);
    }

    #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
    fn prepare_common_frame(
        &mut self,
        ui: &mut HostedSurface,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
    ) -> FrameRequests {
        let bounds = Rect::new(
            0.0,
            0.0,
            input.viewport.size()[0].max(1.0),
            input.viewport.size()[1].max(1.0),
        );
        self.scene.set_viewport(bounds);
        if self.scene.set_reduce_motion(ui.tree.reduced_motion()) {
            self.needs_paint = true;
        }
        self.scene.sync_text(text, input.scale_factor());
        if std::mem::take(&mut self.needs_paint) {
            ui.tree.mark_dirty(self.root, DirtyFlags::PAINT);
        }
        FrameRequests::new(RedrawPolicy::OnDemand, Vec::new())
    }
}

impl PaintOverlay for LiquidGlassApp {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.root).then_some(bounds)
    }

    fn paint(&mut self, _tree: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        self.scene
            .build_draw_list(context.bounds, context.opacity, out);
    }
}

impl HostApp for LiquidGlassApp {
    fn paint_overlay(&mut self, _id: SurfaceId) -> Option<&mut dyn PaintOverlay> {
        Some(self)
    }

    fn cursor_resolver(&self, _id: SurfaceId) -> Option<&CursorResolver<'_>> {
        Some(&self.cursor_resolver)
    }

    fn intercept_input(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
    ) -> bool {
        if let Some(bounds) = ui.tree.bounds(self.root) {
            self.scene.set_viewport(bounds);
        }
        let changed = self.scene.handle_input(event);
        self.active_cursor.set(self.scene.cursor_icon());
        if changed {
            ui.tree.mark_dirty(self.root, DirtyFlags::PAINT);
            true
        } else {
            false
        }
    }

    #[cfg(feature = "backend-wgpu")]
    fn purge_gpu_resources(&mut self) {
        self.gpu_target = None;
    }

    #[cfg(feature = "backend-wgpu")]
    fn on_gpu_recovered(&mut self, _gpu: &mut SharedGpuContext) {
        self.gpu_target = None;
        self.needs_paint = true;
    }

    #[cfg(feature = "backend-wgpu")]
    fn prepare_gpu_target(
        &mut self,
        _id: SurfaceId,
        gpu: &mut SharedGpuContext,
        target: fret_wgpu::PassTargetKey,
    ) {
        if self.gpu_target == Some(target) {
            return;
        }
        let id = fret_wgpu::register_liquid_glass_material_for_frame(
            &gpu.device,
            &mut gpu.renderer,
            target,
            LIQUID_GLASS_BLUR_RADIUS,
            1.0,
            LIQUID_GLASS_BACKDROP_PADDING,
        );
        if self.scene.set_material_id(id) {
            self.needs_paint = true;
        }
        if id != fret_render::MaterialId(0) {
            self.gpu_target = Some(target);
        }
    }

    #[cfg(feature = "backend-wgpu")]
    fn before_frame(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        _gpu: &mut SharedGpuContext,
        _encoder: &mut wgpu::CommandEncoder,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
    ) -> FrameRequests {
        self.prepare_common_frame(ui, input, text)
    }

    #[cfg(feature = "backend-cpu")]
    fn before_cpu_frame(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        cpu: &mut SharedCpuContext,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
    ) -> FrameRequests {
        if !self.cpu_material_installed {
            let material_id = self.scene.material_id();
            cpu.renderer_mut().set_material_hook(Some(Box::new(
                fret_cpu::LiquidGlassCpuMaterial::new(material_id, LIQUID_GLASS_BLUR_RADIUS),
            )));
            self.cpu_material_installed = true;
            self.needs_paint = true;
        }
        self.prepare_common_frame(ui, input, text)
    }
}
