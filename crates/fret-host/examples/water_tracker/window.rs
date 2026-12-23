use std::time::{Duration, Instant};

use fret_core::{InputEvent, InputResponse, NodeId, Transform2d, UiAction, text::TextLayoutCache};
use fret_data::{DataStore, PathId, frame::SurfaceFrameInput, patch::MountedBlueprint};
use fret_host::{
    AppHost, HostCommand, HostConfig, HostWindowId, SurfaceId,
    session::{
        ClipboardService, FrameRequests, HostApp, HostEnvironment, HostedSurface, RedrawPolicy,
        SharedGpuContext,
    },
};

use super::{
    Pond, Result, SIZE, Tracker,
    gpu::PondTextures,
    pond::{DOSES_AT_GOAL, WindowInertia},
};

pub fn run() -> Result<()> {
    let Tracker {
        tree,
        text,
        store,
        base,
        mount,
        pond,
        inertia,
        amount,
        progress,
        full,
        empty,
        odometers,
        ..
    } = Tracker::new()?;
    let root = mount.root();
    let surface = HostedSurface::new(tree, store, base, root);
    let mut config = HostConfig::new("Pixel Art Water Tracker", SIZE[0], SIZE[1]);
    config.min_size = Some(SIZE);
    AppHost::new(config, surface)
        .with_text_cache(text)
        .run(WaterTrackerApp {
            mount,
            pond,
            inertia,
            amount,
            progress,
            full,
            empty,
            odometers,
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
    mount: MountedBlueprint,
    pond: Pond,
    inertia: WindowInertia,
    amount: PathId,
    progress: PathId,
    full: PathId,
    empty: PathId,
    odometers: [NodeId; 2],
    textures: Option<PondTextures>,
    env_reduced_motion: Option<bool>,
}

impl WaterTrackerApp {
    fn publish_volume(&mut self, store: &mut DataStore) {
        let count = self.pond.doses;
        let centiliters = count * 25;
        let remaining = DOSES_AT_GOAL - count;
        let _ = store.set(
            self.amount,
            format!("{}.{:02}", centiliters / 100, centiliters % 100).into(),
        );
        let _ = store.set(
            self.progress,
            match remaining {
                0 => "Goal reached".into(),
                1 => "1 glass to go".into(),
                n => format!("{n} glasses to go").into(),
            },
        );
        let _ = store.set(self.full, (count == DOSES_AT_GOAL).into());
        let _ = store.set(self.empty, (count == 0).into());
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

    fn frame_mounts(&mut self, _id: SurfaceId) -> impl Iterator<Item = &mut MountedBlueprint> {
        std::iter::once(&mut self.mount)
    }

    fn intercept_input(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
    ) -> bool {
        if let InputEvent::PointerMove { point, delta, .. } = event
            && let Some(bounds) = self
                .mount
                .named_node("water")
                .and_then(|id| ui.tree.bounds(id))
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
            self.publish_volume(&mut ui.store);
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
        let (line, tilt) = self.pond.odometer_motion();
        for node in self.odometers {
            if let Ok(mut entry) = ui.tree.node_mut(node) {
                let _ = entry.set_transform(Transform2d {
                    translate: [27.0, line * 420.0 - 54.0],
                    rotation: tilt,
                    ..Default::default()
                });
            }
        }
        if self.textures.is_none() {
            self.textures = PondTextures::register(&gpu.device, &mut gpu.renderer).ok();
        }
        if let Some(textures) = &self.textures {
            textures.upload(&gpu.queue, &mut gpu.renderer, &self.pond);
        }
        FrameRequests::new(redraw_policy(reduced), Vec::new())
    }
}
