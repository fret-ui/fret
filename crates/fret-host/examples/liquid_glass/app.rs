//! Native GPU `fret-host` window runner and `HostApp` integration driving single-capsule
//! (`@fret/liquid-glass`) and multi-capsule morphing (`@fret/liquid-glass-morph`) Liquid Glass
//! shaders on `fret-wgpu` with zero-idle-burn damped spring frame scheduling.

use std::{cell::Cell, rc::Rc};

use fret_base::BaseRuntime;
use fret_core::{
    CursorIcon, CursorResolver, DirtyFlags, InputEvent, NodeId, NodeKind, NodeStyle, UiTree,
    layout::Length,
    paint::{PaintOverlay, PaintOverlayContext},
    text::TextLayoutCache,
};
use fret_data::{DataStore, frame::SurfaceFrameInput};
use fret_host::{
    AppHost, HostBackend, HostConfig, SurfaceId,
    session::{FrameRequests, HostApp, HostedSurface, RedrawPolicy, SharedGpuContext},
};
use fret_render::{DrawList, Rect};

use super::scene::{
    LIQUID_GLASS_BACKDROP_PADDING, LIQUID_GLASS_BLUR_RADIUS, LiquidGlassScene, MIN_WINDOW_SIZE,
    WINDOW_SIZE,
};

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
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
    config.backend = HostBackend::Wgpu;

    let text = create_text_cache();
    let app = LiquidGlassApp::new(root);

    AppHost::new(
        config,
        HostedSurface::new(tree, DataStore::new(), BaseRuntime::default(), root),
    )
    .with_text_cache(text)
    .with_liquid_glass_backdrop(
        fret_host::LiquidGlassBackdropConfig::new()
            .with_blur_radius(LIQUID_GLASS_BLUR_RADIUS)
            .with_saturation(1.0)
            .with_padding(LIQUID_GLASS_BACKDROP_PADDING),
    )
    .run(app)?;
    Ok(())
}

pub fn create_text_cache() -> TextLayoutCache {
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    text.register_font_bytes(ttf_noto_sans::BOLD);
    text
}

/// Interactive GPU `HostApp` owning the Liquid Glass showcase state and shader bindings.
pub struct LiquidGlassApp {
    root: NodeId,
    pub scene: LiquidGlassScene,
    active_cursor: Rc<Cell<CursorIcon>>,
    cursor_resolver: Box<CursorResolver<'static>>,
    gpu_target: Option<fret_wgpu::PassTargetKey>,
    morph_binding: Option<fret_wgpu::LiquidGlassMorphBinding>,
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
            gpu_target: None,
            morph_binding: None,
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

    fn purge_gpu_resources(&mut self) {
        self.gpu_target = None;
        self.morph_binding = None;
    }

    fn on_gpu_recovered(&mut self, _gpu: &mut SharedGpuContext) {
        self.gpu_target = None;
        self.morph_binding = None;
        self.needs_paint = true;
    }

    fn prepare_gpu_target(
        &mut self,
        _id: SurfaceId,
        gpu: &mut SharedGpuContext,
        target: fret_wgpu::PassTargetKey,
    ) {
        if self.gpu_target == Some(target) {
            return;
        }
        // `@fret/liquid-glass` is registered automatically by `AppHost`'s built-in material
        // adapter; query its id and register the showcase-specific morph shader alongside it.
        let id = gpu
            .renderer
            .material_id(fret_wgpu::LIQUID_GLASS_MATERIAL)
            .unwrap_or_else(|| {
                fret_wgpu::register_liquid_glass_material_for_frame(
                    &gpu.device,
                    &mut gpu.renderer,
                    target,
                    LIQUID_GLASS_BLUR_RADIUS,
                    1.0,
                    LIQUID_GLASS_BACKDROP_PADDING,
                )
            });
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

    fn before_frame(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        gpu: &mut SharedGpuContext,
        _encoder: &mut wgpu::CommandEncoder,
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
        if let Some(binding) = &self.morph_binding {
            binding.update(&gpu.queue, &self.scene.active_morph_group());
        }
        let policy = if still_animating {
            RedrawPolicy::Continuous
        } else {
            RedrawPolicy::OnDemand
        };
        FrameRequests::new(policy, Vec::new())
    }
}
