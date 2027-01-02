use std::time::{Duration, Instant};

use fret_core::{InputEvent, InputResponse, UiAction, text::TextLayoutCache};
use fret_data::{
    frame::SurfaceFrameInput,
    runtime::{BundleMountOptions, FretBundle},
};
use fret_host::{
    AppHost, HostCommand, HostConfig, HostWindowId, LiveMount, SurfaceId,
    session::{
        ClipboardService, FrameRequests, HostApp, HostEnvironment, HostedSurface, RedrawPolicy,
        SharedGpuContext,
    },
};

use super::{
    ACTIONS, Pond, Result, SIZE, SceneNodes, VolumePaths, apply_odometer_motion, bind_scene_nodes,
    gpu::PondTextures, pond::WindowInertia,
};

pub fn run() -> Result<()> {
    let compiled = FretBundle::compile_single_module(include_str!("scene.fret"))?;
    let pond = Pond::new();
    let mut paths = None;
    let mut nodes = None;
    let mut config = HostConfig::new("Pixel Art Water Tracker", SIZE[0], SIZE[1]);
    config.min_size = Some(SIZE);
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    text.register_font_bytes(ttf_noto_sans::BOLD);

    AppHost::with_mount(config, |(tree, store, controls)| -> Result<LiveMount> {
        let volume_paths = VolumePaths::new(store);
        volume_paths.publish(store, pond.doses);
        let extern_paths = volume_paths.extern_paths();
        let mount = LiveMount::mount_bundle(
            (tree, store, controls),
            &compiled,
            "WaterTracker",
            BundleMountOptions::default()
                .with_extern_paths(&extern_paths)
                .with_actions(ACTIONS),
        )?;
        nodes = Some(bind_scene_nodes(tree, &mount)?);
        paths = Some(volume_paths);
        Ok(mount)
    })?
    .with_text_cache(text)
    .run(WaterTrackerApp {
        pond,
        inertia: WindowInertia::default(),
        paths: paths.ok_or("missing volume paths")?,
        nodes: nodes.ok_or("missing water scene nodes")?,
        textures: None,
        env_reduced_motion: env_reduced_motion(),
    })?;
    Ok(())
}

fn env_reduced_motion() -> Option<bool> {
    std::env::var("FRET_REDUCED_MOTION")
        .ok()
        .map(|value| matches!(value.as_str(), "1" | "true"))
}

pub(super) fn redraw_policy(reduced_motion: bool) -> RedrawPolicy {
    if reduced_motion {
        RedrawPolicy::OnDemand
    } else {
        RedrawPolicy::Continuous
    }
}

struct WaterTrackerApp {
    pond: Pond,
    inertia: WindowInertia,
    paths: VolumePaths,
    nodes: SceneNodes,
    textures: Option<PondTextures>,
    env_reduced_motion: Option<bool>,
}

impl HostApp for WaterTrackerApp {
    fn on_window_moved(&mut self, _id: HostWindowId, position: [i32; 2], scale: f32) {
        if let Some([dx, dy]) = self.inertia.sample(position, scale, Instant::now()) {
            self.pond.apply_window_impulse(dx, dy);
        }
    }

    fn environment(&mut self, _id: SurfaceId, preferences: &mut HostEnvironment) {
        if let Some(reduced) = self.env_reduced_motion {
            preferences.reduced_motion = reduced;
        }
    }

    fn intercept_input(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
    ) -> bool {
        if let InputEvent::PointerMove { point, delta, .. } = event
            && let Some(bounds) = ui.tree.bounds(self.nodes.water)
            && bounds.width > 0.0
            && bounds.height > 0.0
        {
            self.pond.stir(
                (point[0] - bounds.x) / bounds.width,
                (point[1] - bounds.y) / bounds.height,
                delta[0] / bounds.width,
                delta[1] / bounds.height,
            );
        }
        false
    }

    fn on_actions(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        _event: Option<&InputEvent>,
        _response: &mut InputResponse,
        _clipboard: &mut ClipboardService,
        _text: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        let mut changed = false;
        for item in ui.take_published_actions() {
            if let UiAction::Trigger { action, .. } = item.action {
                changed |= match ui.store.action_interner().resolve(action) {
                    Some("water.add") => self.pond.pour(),
                    Some("water.undo") => self.pond.undo(),
                    _ => false,
                };
            }
        }
        if changed {
            self.paths.publish(&mut ui.store, self.pond.doses);
            return vec![HostCommand::Redraw(id)];
        }
        Vec::new()
    }

    fn purge_gpu_resources(&mut self) {
        self.textures = None;
    }

    fn on_gpu_recovered(&mut self, gpu: &mut SharedGpuContext) {
        self.textures = PondTextures::register(&gpu.device, &mut gpu.renderer).ok();
    }

    fn before_frame(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        gpu: &mut SharedGpuContext,
        _encoder: &mut wgpu::CommandEncoder,
        input: SurfaceFrameInput,
        _text: &mut TextLayoutCache,
    ) -> FrameRequests {
        let reduced = ui.tree.reduced_motion();
        if reduced {
            self.pond.settle();
        } else {
            self.pond
                .advance(Duration::from_secs_f32(input.delta_seconds.max(0.0)));
        }
        let _ = apply_odometer_motion(&mut ui.tree, self.nodes.odometers, &self.pond);
        if self.textures.is_none() {
            self.textures = PondTextures::register(&gpu.device, &mut gpu.renderer).ok();
        }
        if let Some(textures) = &self.textures {
            textures.upload(&gpu.queue, &mut gpu.renderer, &self.pond);
        }
        FrameRequests::new(redraw_policy(reduced), Vec::new())
    }
}
