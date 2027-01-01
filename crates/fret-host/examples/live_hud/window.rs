use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use fret_core::{
    DirtyFlags, InputDeviceId, InputEvent, InputResponse, KeyCode, SurfaceOrigin, UiCue,
    WakeDemand, WakeLeaseId, WakeReason, paint::PaintOverlay, text::TextLayoutCache,
};
use fret_data::{LiveOpsOverlay, frame::SurfaceFrameInput, runtime::MountedBundle};
use fret_host::{
    AppHost, ClipboardService, FrameRequests, HostApp, HostBackend, HostCommand, HostConfig,
    HostEventProxy, HostWindowId, PresentGear, SharedGpuContext, SurfaceId,
    session::{HostEvent, HostedSurface},
};
use fret_render::Color;
use fret_wgpu::{BatchBreak, FrameStats};

use super::{
    Initial, Result,
    gpu::{GpuFrame, Resources, ShaderChange, renderer_stats_snapshot},
    hud::{Hud, HudState, HudUpdate, normalize_gamepad_cancel},
    reload::Worker,
};

const TITLE: &str = "Fret | Field operations";

pub(super) fn run(root: PathBuf) -> Result<()> {
    let (app, surface, text) = App::load(&root)?;
    let failure = app.failure.clone();
    let mut config = HostConfig::new(TITLE, 800, 550);
    config.min_size = Some([576, 464]);
    config.clear_color = Color::from_linear(0.004, 0.009, 0.017, 1.0);
    config.backend = HostBackend::Wgpu;
    AppHost::new(config, surface)
        .with_text_cache(text)
        .with_present_gear(PresentGear::ReactiveDemand)
        .into_session()?
        .with_gamepad_backend(SurfaceId::ROOT, super::gamepad_backend())
        .run(app)?;
    failure.take().map_or(Ok(()), Err)
}

struct App {
    hud: HudState,
    origin: SurfaceOrigin,
    initial: Option<Box<Initial>>,
    proxy: Option<HostEventProxy>,
    failure: Rc<Cell<Option<Box<dyn std::error::Error>>>>,
    worker: Option<Worker>,
    liveops: LiveOpsOverlay,
    resources: Resources,
    title_changed: bool,
    cooldown_wake: Option<WakeLeaseId>,
}

impl App {
    fn load(root: &Path) -> Result<(Self, HostedSurface, TextLayoutCache)> {
        let (hud, initial) = Initial::load(root)?;
        let Hud {
            tree,
            store,
            controls,
            state,
            text,
            ..
        } = *hud;
        let surface = HostedSurface::new(tree, store, controls, state.mounted.root());
        let app = Self {
            hud: state,
            origin: surface.surface_origin(),
            initial: Some(initial),
            proxy: None,
            failure: Rc::default(),
            worker: None,
            liveops: LiveOpsOverlay::default(),
            resources: Resources::default(),
            title_changed: true,
            cooldown_wake: None,
        };
        Ok((app, surface, text))
    }

    fn window_title(&self) -> String {
        let material = self
            .resources
            .last_known_good_material()
            .map_or(0, |(generation, _)| generation);
        let rejected = if self.resources.last_material_rejected().is_some() {
            " (edit rejected)"
        } else {
            ""
        };
        let rolled_back = if self
            .liveops
            .last_receipt()
            .is_some_and(|receipt| receipt.rolled_back() || receipt.failure().is_some())
        {
            " (edit rolled back)"
        } else {
            ""
        };
        format!(
            "{TITLE} | Material {material}{rejected} | LiveOps {}{rolled_back}",
            self.liveops.generation()
        )
    }

    fn publish(
        &mut self,
        ui: &mut HostedSurface,
        gpu: &mut SharedGpuContext,
        text: &mut TextLayoutCache,
    ) -> Result<()> {
        let mut frame = GpuFrame::window(gpu, &mut self.resources);
        if let Some(initial) = self.initial.take() {
            let proxy = self.proxy.clone();
            let wake = move || {
                if let Some(proxy) = &proxy {
                    let _ = proxy.send_event(HostEvent::Commands(vec![HostCommand::Redraw(
                        SurfaceId::ROOT,
                    )]));
                }
            };
            self.worker =
                Some(initial.publish(&mut frame, &mut self.hud, &mut self.liveops, wake)?);
        }
        let Some(worker) = &self.worker else {
            return Ok(());
        };
        match worker.publish(
            &mut HudUpdate::hosted(&mut self.hud, ui, text),
            &mut frame,
            &mut self.liveops,
        ) {
            Ok(None) => return Ok(()),
            Ok(Some(reload)) => {
                let shader = match reload.shader {
                    Some(ShaderChange::Parameters) => " (updated shader parameters)",
                    Some(ShaderChange::Pipeline) => " (compiled shader pipeline)",
                    None => "",
                };
                eprintln!(
                    "HUD reload committed in {:.2} ms{shader}",
                    reload.elapsed.as_secs_f64() * 1000.0
                );
                if ui.root != self.hud.mounted.root() {
                    self.release_cooldown(ui);
                    ui.root = self.hud.mounted.root();
                    self.origin = ui.surface_origin();
                }
            }
            Err(error) => eprintln!("HUD edit rejected ({error})"),
        }
        self.title_changed = true;
        Ok(())
    }

    fn release_cooldown(&mut self, ui: &mut HostedSurface) {
        if let Some(lease) = self.cooldown_wake.take() {
            ui.tree.release_wake_lease(lease);
        }
    }

    fn advance(&mut self, ui: &mut HostedSurface, now: Instant) {
        self.hud.advance(&mut ui.store, now);
        let due = self.hud.next_sample(&ui.tree, now);
        if (due.is_some() || self.cooldown_wake.is_some() || self.title_changed)
            && let Some(node) = self.hud.cooldown.node
        {
            ui.tree.mark_dirty(node, DirtyFlags::PAINT);
        }
        let Some(due) = due else {
            self.release_cooldown(ui);
            return;
        };
        let delay = due.saturating_duration_since(now);
        let demand = WakeDemand::OneShotDeadline {
            deadline_ns: ui
                .tree
                .frame_monotonic_ns()
                .saturating_add(delay.as_nanos() as u64),
        };
        if let Some(lease) = self.cooldown_wake
            && ui.tree.update_wake_lease(lease, demand)
        {
            return;
        }
        self.cooldown_wake =
            Some(
                ui.tree
                    .acquire_wake_lease(ui.root, None, WakeReason::Animation, demand),
            );
    }

    fn fail(&self, error: Box<dyn std::error::Error>) {
        self.failure.set(Some(error));
        if let Some(proxy) = &self.proxy {
            let _ = proxy.send_event(HostEvent::Commands(vec![HostCommand::Exit]));
        }
    }
}

impl HostApp for App {
    fn ready(&mut self, proxy: HostEventProxy) {
        self.proxy = Some(proxy);
    }

    fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
        std::iter::once(&mut self.hud.mounted)
    }

    fn flush_surface_mounts(
        &mut self,
        id: SurfaceId,
        runtime: &mut fret_host::UiSurfaceRuntime<'_>,
    ) -> std::result::Result<(), fret_data::BlueprintError> {
        let (tree, store) = runtime.frame.tree_store_mut();
        if let Err(error) = self.hud.sync_hosted_inspector(tree, store) {
            eprintln!("HUD inspector sync failed ({error})");
        }
        runtime.flush(self.frame_mounts(id))?;
        // Layout feedback can republish the authored image after before_frame.
        let (tree, store) = runtime.frame.tree_store_mut();
        self.hud.update_panel_background(tree, store);
        Ok(())
    }

    fn intercept_input(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
    ) -> bool {
        self.intercept_input_for_device(id, ui, InputDeviceId::DEFAULT, event)
    }

    fn intercept_input_for_device(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        device: InputDeviceId,
        event: &InputEvent,
    ) -> bool {
        let intercepted = self
            .hud
            .intercept_for_device(&mut ui.tree, &mut ui.store, device, event)
            .unwrap_or_else(|error| {
                eprintln!("HUD input failed ({error})");
                true
            });
        if intercepted {
            ui.tree.request_anim_frame(ui.root);
            return true;
        }
        // Match headless GamepadEast -> Cancel normalization when DevTools did not claim it.
        if let Some(cancel) = normalize_gamepad_cancel(event) {
            let response = ui.tree.dispatch(ui.root, cancel, Default::default());
            if response.consumed {
                ui.tree.request_anim_frame(ui.root);
            }
            return response.consumed;
        }
        false
    }

    fn on_actions(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        event: Option<&InputEvent>,
        response: &mut InputResponse,
        _: &mut ClipboardService,
        _: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        if let Some(event) = event
            && let Some(tap) = self.hud.tools.event_tap()
        {
            tap.record_input(ui.surface_origin(), event, response);
        }
        for item in ui.take_published_actions() {
            if let Err(error) =
                self.hud
                    .handle_action(&mut ui.tree, &mut ui.store, &item.action, Instant::now())
            {
                eprintln!("HUD action failed ({error})");
            }
        }
        if !response.consumed
            && !response.suppressed
            && matches!(event, Some(InputEvent::KeyDown { stroke, repeat: false }) if stroke.key == KeyCode::Escape)
            && self.hud.can_quit_on_escape(&ui.tree)
        {
            return vec![HostCommand::Exit];
        }
        Vec::new()
    }

    fn on_cues(&mut self, _: SurfaceId, cues: &[UiCue]) {
        if let Some(tap) = self.hud.tools.event_tap() {
            for cue in cues {
                tap.record_cue(self.origin, cue);
            }
        }
    }

    fn on_gpu_recovered(&mut self, gpu: &mut SharedGpuContext) {
        let mut restored = Resources::default();
        if let Err(error) = GpuFrame::window(gpu, &mut restored).restore(&self.resources) {
            return self.fail(error);
        }
        self.resources = restored;
        let (material, glow) = self.resources.active_material();
        self.hud.set_material(material, glow);
        self.title_changed = true;
    }

    fn before_frame(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        gpu: &mut SharedGpuContext,
        _: &mut wgpu::CommandEncoder,
        mut input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
    ) -> FrameRequests {
        let before_rev = ui.store.value_revision();
        if let Err(error) = self.publish(ui, gpu, text) {
            self.fail(error);
            return FrameRequests::default();
        }
        input.root = ui.root;
        self.advance(ui, Instant::now());
        // Flush any DataStore updates produced by hot-reload or cooldown expiry before
        // preparing panel paint so this frame never tears between GPU resources and mounts.
        if ui.store.value_revision() != before_rev
            && let Err(error) =
                ui.controls
                    .flush(&mut ui.tree, &mut ui.store, &mut self.hud.mounted)
        {
            eprintln!("HUD mount flush failed ({error})");
        }
        if self.title_changed || self.hud.tools.is_open() {
            ui.tree.mark_dirty(ui.root, DirtyFlags::PAINT);
        }
        self.hud
            .prepare_hosted_paint(&mut ui.tree, &ui.store, text, input);
        FrameRequests::default()
    }

    fn paint_overlay(&mut self, _: SurfaceId) -> Option<&mut dyn PaintOverlay> {
        Some(&mut self.hud)
    }

    fn wants_batch_trace(&self, _: SurfaceId) -> bool {
        self.hud.tools.wants_batch_trace()
    }

    fn batch_trace(&mut self, _: SurfaceId, trace: &mut dyn Iterator<Item = BatchBreak>) {
        self.hud.set_batch_trace(trace);
    }

    fn presented(
        &mut self,
        surface: SurfaceId,
        _: HostWindowId,
        stats: FrameStats,
    ) -> Vec<HostCommand> {
        let mut commands = Vec::new();
        if self.hud.tools.is_open() {
            self.hud
                .tools
                .set_renderer_stats(renderer_stats_snapshot(stats));
            if self.hud.batches_changed {
                commands.push(HostCommand::Redraw(surface));
            }
        }
        if std::mem::take(&mut self.title_changed) {
            commands.push(HostCommand::SetTitle {
                window: HostWindowId::PRIMARY,
                title: self.window_title(),
            });
        }
        commands
    }
}

#[cfg(test)]
mod tests;
