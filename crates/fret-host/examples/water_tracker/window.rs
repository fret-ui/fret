#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
use std::time::Duration;
use std::time::Instant;

use fret_core::{InputEvent, InputResponse, UiAction, text::TextLayoutCache};
#[cfg(feature = "backend-cpu")]
use fret_cpu::{CpuSampler, CpuTexture, CpuTextureFilter};
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_data::frame::SurfaceFrameInput;
use fret_data::runtime::{BundleMountOptions, FretBundle};
#[cfg(feature = "backend-cpu")]
use fret_host::SharedCpuContext;
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_host::session::FrameRequests;
#[cfg(feature = "backend-wgpu")]
use fret_host::session::SharedGpuContext;
use fret_host::{
    AppHost, HostBackend, HostCommand, HostConfig, HostWindowId, LiveMount, SurfaceId,
    session::{ClipboardService, HostApp, HostEnvironment, HostedSurface, RedrawPolicy},
};

#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
use super::apply_odometer_motion;
#[cfg(feature = "backend-wgpu")]
use super::gpu::PondTextures;
use super::{
    ACTIONS, Pond, Result, SIZE, SceneNodes, VolumePaths, bind_scene_nodes, pond::WindowInertia,
};
#[cfg(feature = "backend-cpu")]
use super::{ART, FOREGROUND, SILHOUETTE, pond::SIDE};

pub fn run(backend: HostBackend) -> Result<()> {
    let compiled = FretBundle::compile_single_module(include_str!("scene.fret"))?;
    let pond = Pond::new();
    let mut paths = None;
    let mut nodes = None;
    let mut config = HostConfig::new("Pixel Art Water Tracker", SIZE[0], SIZE[1]);
    config.min_size = Some(SIZE);
    config.backend = backend;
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
        #[cfg(feature = "backend-wgpu")]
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

#[allow(dead_code)]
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
    #[cfg(feature = "backend-wgpu")]
    textures: Option<PondTextures>,
    env_reduced_motion: Option<bool>,
}

impl WaterTrackerApp {
    #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
    fn advance_host_frame(
        &mut self,
        ui: &mut HostedSurface,
        input: SurfaceFrameInput,
    ) -> FrameRequests {
        let reduced = ui.tree.reduced_motion();
        if reduced {
            self.pond.settle();
        } else {
            self.pond
                .advance(Duration::from_secs_f32(input.delta_seconds.max(0.0)));
        }
        let _ = apply_odometer_motion(&mut ui.tree, self.nodes.odometers, &self.pond);
        FrameRequests::new(redraw_policy(reduced), Vec::new())
    }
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

    #[cfg(feature = "backend-wgpu")]
    fn purge_gpu_resources(&mut self) {
        self.textures = None;
    }

    #[cfg(feature = "backend-wgpu")]
    fn on_gpu_recovered(&mut self, gpu: &mut SharedGpuContext) {
        self.textures = PondTextures::register(&gpu.device, &mut gpu.renderer).ok();
    }

    #[cfg(feature = "backend-wgpu")]
    fn before_frame(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        gpu: &mut SharedGpuContext,
        _encoder: &mut wgpu::CommandEncoder,
        input: SurfaceFrameInput,
        _text: &mut TextLayoutCache,
    ) -> FrameRequests {
        let requests = self.advance_host_frame(ui, input);
        if self.textures.is_none() {
            self.textures = PondTextures::register(&gpu.device, &mut gpu.renderer).ok();
        }
        if let Some(textures) = &self.textures {
            textures.upload(&gpu.queue, &mut gpu.renderer, &self.pond);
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
        _text: &mut TextLayoutCache,
    ) -> FrameRequests {
        let requests = self.advance_host_frame(ui, input);
        let side = SIDE as u32;
        let nearest = CpuSampler::default().with_filter(CpuTextureFilter::Nearest);
        for (id, pixels) in [
            (ART, self.pond.pixels.as_ref()),
            (FOREGROUND, self.pond.foreground.as_ref()),
            (SILHOUETTE, self.pond.silhouette.as_ref()),
        ] {
            if let Ok(texture) = CpuTexture::from_rgba8(side, side, pixels) {
                cpu.renderer_mut()
                    .register_texture(id, texture.with_sampler(nearest));
            }
        }
        requests
    }
}
