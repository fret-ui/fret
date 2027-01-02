//! Native `fret-host` window runner and `HostApp` integration supporting both GPU
//! (`fret-wgpu`) and CPU (`fret-cpu`) single-capsule and multi-capsule morphing
//! Liquid Glass materials with zero-idle-burn damped spring frame scheduling.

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

    let mut config = HostConfig::new("Fret · Tahoe Liquid Glass", WINDOW_SIZE[0], WINDOW_SIZE[1]);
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

/// Composite CPU material hook dispatching both single-capsule (`@fret/liquid-glass`)
/// and smooth-minimum morphing (`@fret/liquid-glass-morph`) materials.
#[cfg(feature = "backend-cpu")]
pub struct DualLiquidGlassCpuMaterial {
    single: fret_cpu::LiquidGlassCpuMaterial,
    morph: fret_cpu::LiquidGlassMorphCpuMaterial,
}

#[cfg(feature = "backend-cpu")]
impl DualLiquidGlassCpuMaterial {
    pub fn new(
        single_id: fret_render::MaterialId,
        morph_id: fret_render::MaterialId,
        blur_radius: f32,
        group: fret_render::liquid_glass::LiquidGlassMorphGroup,
    ) -> Self {
        Self {
            single: fret_cpu::LiquidGlassCpuMaterial::new(single_id, blur_radius),
            morph: fret_cpu::LiquidGlassMorphCpuMaterial::new(morph_id, blur_radius, group),
        }
    }

    pub fn shared_morph_group(
        &self,
    ) -> std::sync::Arc<std::sync::RwLock<fret_render::liquid_glass::LiquidGlassMorphGroup>> {
        self.morph.shared_group()
    }
}

#[cfg(feature = "backend-cpu")]
impl fret_cpu::CpuMaterialHook for DualLiquidGlassCpuMaterial {
    fn supports(&self, material: fret_render::MaterialId) -> bool {
        self.single.supports(material) || self.morph.supports(material)
    }

    fn backdrop_blur_radius(&self, material: fret_render::MaterialId) -> f32 {
        if self.morph.supports(material) {
            self.morph.backdrop_blur_radius(material)
        } else {
            self.single.backdrop_blur_radius(material)
        }
    }

    fn padding(&self, material: fret_render::MaterialId) -> f32 {
        if self.morph.supports(material) {
            self.morph.padding(material)
        } else {
            self.single.padding(material)
        }
    }

    fn sample(&self, sample: fret_cpu::CpuMaterialSample<'_>) -> fret_render::Color {
        if self.morph.supports(sample.material) {
            self.morph.sample(sample)
        } else {
            self.single.sample(sample)
        }
    }
}

/// Interactive `HostApp` owning the Liquid Glass showcase state and dual-backend hooks.
pub struct LiquidGlassApp {
    root: NodeId,
    pub scene: LiquidGlassScene,
    active_cursor: Rc<Cell<CursorIcon>>,
    cursor_resolver: Box<CursorResolver<'static>>,
    #[cfg(feature = "backend-wgpu")]
    gpu_target: Option<fret_wgpu::PassTargetKey>,
    #[cfg(feature = "backend-wgpu")]
    morph_binding: Option<fret_wgpu::LiquidGlassMorphBinding>,
    #[cfg(feature = "backend-cpu")]
    cpu_morph_group:
        Option<std::sync::Arc<std::sync::RwLock<fret_render::liquid_glass::LiquidGlassMorphGroup>>>,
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
            #[cfg(feature = "backend-wgpu")]
            morph_binding: None,
            #[cfg(feature = "backend-cpu")]
            cpu_morph_group: None,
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
        let spring_moved = self.scene.step_springs(input.delta_seconds);
        let still_animating = self.scene.has_active_springs();
        if spring_moved || still_animating {
            self.needs_paint = true;
        }
        self.scene.sync_text(text, input.scale_factor());
        if std::mem::take(&mut self.needs_paint) {
            ui.tree.mark_dirty(self.root, DirtyFlags::PAINT);
        }
        let policy = if still_animating {
            RedrawPolicy::Continuous
        } else {
            RedrawPolicy::OnDemand
        };
        FrameRequests::new(policy, Vec::new())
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
        self.morph_binding = None;
    }

    #[cfg(feature = "backend-wgpu")]
    fn on_gpu_recovered(&mut self, _gpu: &mut SharedGpuContext) {
        self.gpu_target = None;
        self.morph_binding = None;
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
        if let Some((morph_id, binding)) = fret_wgpu::register_liquid_glass_morph_material_for_frame(
            &gpu.device,
            &mut gpu.renderer,
            target,
            LIQUID_GLASS_BLUR_RADIUS,
            1.0,
            LIQUID_GLASS_BACKDROP_PADDING,
        ) {
            binding.update(&gpu.queue, &self.scene.active_morph_group());
            if self.scene.set_morph_material_id(morph_id) {
                self.needs_paint = true;
            }
            self.morph_binding = Some(binding);
        }
        if id != fret_render::MaterialId(0) && self.morph_binding.is_some() {
            self.gpu_target = Some(target);
        }
    }

    #[cfg(feature = "backend-wgpu")]
    fn before_frame(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        gpu: &mut SharedGpuContext,
        _encoder: &mut wgpu::CommandEncoder,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
    ) -> FrameRequests {
        let requests = self.prepare_common_frame(ui, input, text);
        if let Some(binding) = &self.morph_binding {
            binding.update(&gpu.queue, &self.scene.active_morph_group());
        }
        requests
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
        let requests = self.prepare_common_frame(ui, input, text);
        let group = self.scene.active_morph_group();
        if let Some(shared) = &self.cpu_morph_group {
            *shared
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = group;
        } else {
            let hook = DualLiquidGlassCpuMaterial::new(
                self.scene.material_id(),
                self.scene.morph_material_id(),
                LIQUID_GLASS_BLUR_RADIUS,
                group,
            );
            self.cpu_morph_group = Some(hook.shared_morph_group());
            cpu.renderer_mut().set_material_hook(Some(Box::new(hook)));
            self.needs_paint = true;
            ui.tree.mark_dirty(self.root, DirtyFlags::PAINT);
        }
        requests
    }
}
