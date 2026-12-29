//! Frame processing, presentation, GPU recovery and idle scheduling.

use std::time::{Duration, Instant};

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::super::docking::SolvedWindow;
#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
use fret_core::FrameClockSample;
use fret_core::text::TextLayoutCache;
use fret_core::{InputResponse, WakeDemand};
#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
use fret_data::frame::SurfaceFrameInput;
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_data::frame::SurfaceFrameResult;
#[cfg(feature = "backend-cpu")]
use fret_render::DamageRegion;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_render::DrawList;
#[cfg(feature = "backend-wgpu")]
use fret_wgpu::{
    FrameRingUpload, FrameStats, PassTargetKey, RenderError, StagingError, StagingUploadToken,
    UiPassState,
    debug_labels::{self, EncoderDebugGroup},
};
use winit::event_loop::{ActiveEventLoop, ControlFlow};

#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
use super::super::HostCommand;
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use super::super::RedrawPolicy;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::super::docking::DockContainer;
#[cfg(feature = "vello")]
use super::super::gpu::VectorFrame;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::super::window::NativeWindow;
use super::super::window::{PLATFORM_RETRY_DELAY, live_window};
#[cfg(feature = "backend-wgpu")]
use super::super::{
    DeviceErrorState,
    gpu::gpu_error,
    window::{SurfaceSchedule, WindowGpu},
};
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::super::{FrameRequests, SurfacePaintIdentity, Surfaces};
use super::super::{HostApp, HostError, HostSession, HostedSurface};
use super::Driver;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::dock_paint::{Painter, compose_pane, compose_surface};
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::drag::MOUSE_CANCEL;
use super::input::RawReleaseWait;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use super::input::apply_input_lock;
#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
use super::{ActionDelivery, ActionServices, deliver_host_effects, publish_host_effects};
#[cfg(feature = "backend-cpu")]
use crate::cpu::PresentFrame;
#[cfg(feature = "backend-wgpu")]
use crate::surface::{BackoffAction, GpuErrorScopes, SurfaceAcquireOutcome, WindowSubmissions};
use crate::{HostWindowId, SurfaceId};

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
enum PresentedFrame {
    #[cfg(feature = "backend-wgpu")]
    Wgpu(FrameStats),
    #[cfg(feature = "backend-cpu")]
    Cpu(Option<fret_cpu::CpuFrameStats>),
}

#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
use fret_render::{ProfileGuard, ProfileSpan, ProfilerSink};

#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
use super::super::profile_sink;

#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
pub(in crate::session) struct RedrawActions<'a> {
    pub(in crate::session) profiler: &'a mut Option<Box<dyn ProfilerSink>>,
    pub(in crate::session) services: ActionServices<'a>,
    pub(in crate::session) commands: &'a mut Vec<HostCommand>,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
struct AdmittedWindowFrame {
    surface: SurfaceId,
    input: SurfaceFrameInput,
    clock: FrameClockSample,
}

#[cfg(all(
    feature = "devtools",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
#[derive(Clone, Copy)]
struct FrameLatency {
    started: Instant,
    budget: Duration,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
fn paint_dock_window<F>(
    surface: &SolvedWindow,
    painter: &mut Painter<'_, F>,
) -> Result<(), HostError>
where
    F: FnMut(
        fret_dockspace::PanePlacement,
        &mut DrawList,
        &mut TextLayoutCache,
    ) -> Result<(), HostError>,
{
    super::dock_paint::paint_window(surface, painter)?;
    if let Some(overlay) = surface.overlay {
        painter.paint_content(overlay)?;
    }
    Ok(())
}

impl HostSession {
    /// Renders a docked frame at a fixed clock via the CPU backend. The coordinates
    /// specify physical dimensions, DPI and zoom. Native input retains its presented frame.
    /// After preflight, rendering advances the live surfaces' mount, layout, frame and paint
    /// state and invokes app hooks, even if a later pane or render fails. Use a dedicated
    /// session when this advancement is undesirable.
    #[cfg(feature = "backend-cpu")]
    pub fn capture_dock_composite(
        &mut self,
        app: &mut impl HostApp,
        coordinates: super::super::SurfaceCoordinates,
    ) -> Result<super::super::DockComposite, HostError> {
        self.capture_dock_composite_with_limits(app, coordinates, Default::default())
    }

    /// Like [Self::capture_dock_composite], with tighter output limits. Preflight errors
    /// leave the session and application untouched.
    #[cfg(feature = "backend-cpu")]
    pub fn capture_dock_composite_with_limits(
        &mut self,
        app: &mut impl HostApp,
        coordinates: super::super::SurfaceCoordinates,
        limits: super::super::DockCaptureLimits,
    ) -> Result<super::super::DockComposite, HostError> {
        let size = coordinates.pixels;
        limits.validate(size, coordinates.scale())?;
        let mapping = coordinates.mapping();
        let mut dock = self.dock.as_ref().ok_or(HostError::Dock)?.capture_copy()?;
        let environment = super::super::HostEnvironment {
            theme: self.config.theme,
            ..Default::default()
        };
        if dock.titles.active_item.is_none() {
            dock.titles.active_item = self
                .windows
                .get(&HostWindowId::PRIMARY)
                .and_then(|w| w.active)
                .and_then(|id| dock.bound_item(id));
        }
        app.dock_environment(&environment);
        let palette = dock.chrome_theme(app, &environment);
        let solved = dock.prepare_with_theme(
            app,
            &mut self.text,
            mapping.logical_size(),
            mapping.scale(),
            palette,
        );
        let solved = solved.inspect_err(|_| dock.titles.clear(&mut self.text))?;
        let mut list = DrawList::new();
        list.set_font_scope(self.text.font_scope());
        let cpu = self.rendering.cpu.get_or_insert_with(Default::default);
        let mut titles = std::mem::take(&mut dock.titles);
        let result = compose_surface(&mut list, mapping, |list| {
            paint_dock_window(
                &solved,
                &mut Painter {
                    list,
                    text: &mut self.text,
                    titles: &mut titles,
                    strips: solved.strips(),
                    layout: Some(solved.layout()),
                    scale: mapping.scale(),
                    palette,
                    chrome: None,
                    pane: |pane: fret_dockspace::PanePlacement,
                           list: &mut DrawList,
                           text: &mut TextLayoutCache| {
                        let id = solved.surface_id(&dock, pane.item);
                        let (ui, _) = self
                            .surfaces
                            .get_mut(&id)
                            .ok_or(HostError::MissingSurface(id))?;
                        app.prepare_surface(id, ui);
                        let mut input =
                            super::super::window::pane_frame_input(pane, ui, 0., mapping);
                        let clock = FrameClockSample {
                            frame_epoch: ui.next_native_frame_epoch(),
                            dt_seconds: 0.,
                            monotonic_ns: 0,
                        };
                        environment.sync(id, ui, app, &mut input, coordinates);
                        input.force_extract = true;
                        ui.with_redraw_epoch(|ui| {
                            let flush = ProfileGuard::new(
                                profile_sink(&mut self.profiler),
                                ProfileSpan::Flush,
                            );
                            ui.flush_mounts_with_app(id, Some(input.with_clock(clock)), text, app)?;
                            drop(flush);
                            layout_for_redraw(
                                ui,
                                id,
                                input,
                                text,
                                app,
                                profile_sink(&mut self.profiler),
                            )?;
                            let revision = ui.store.value_revision();
                            let _ = app.before_cpu_frame(id, ui, cpu, input, text);
                            ui.request_publication_after(revision);
                            finish_surface_frame(
                                ui,
                                id,
                                input,
                                clock,
                                text,
                                app,
                                profile_sink(&mut self.profiler),
                            )?;
                            self.capture_mismatched_layouts.insert(
                                id,
                                (
                                    ui.tree.id(),
                                    ui.tree.settled_layout_revision(),
                                    [pane.layout_bounds.width, pane.layout_bounds.height],
                                ),
                            );
                            list.set_font_scope(ui.list.font_scope());
                            compose_pane(list, &ui.list, pane, |slot| slot)
                        })
                    },
                },
            )
        });
        titles.clear(&mut self.text);
        result?;
        list.set_font_scope(self.text.font_scope());
        cpu.sync_uploads(&self.rendering.uploads)?;
        cpu.renderer.set_clear_color(self.config.clear_color);
        let rgba = crate::cpu::render_rgba(
            &mut cpu.renderer,
            PresentFrame {
                list: &list,
                size,
                scale_factor: mapping.scale(),
                damage: DamageRegion::FULL,
                fonts: &self.text,
            },
        )?;
        Ok(super::super::DockComposite { size, rgba })
    }

    /// Advances every visible pane of the primary dock through the production
    /// `PaneScheduling`, `PaneWakeStats`, and display-list composition path
    /// without opening a native window.
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub fn step_dock_frame(
        &mut self,
        app: &mut impl HostApp,
        coordinates: super::super::SurfaceCoordinates,
    ) -> Result<(), HostError> {
        self.step_dock_frame_with_dt(app, coordinates, 0.)
    }

    /// Like [`Self::step_dock_frame`], advancing the headless monotonic clock by `dt_seconds`
    /// so timers and caret blink deadlines settle deterministically without sleeping.
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub fn step_dock_frame_with_dt(
        &mut self,
        app: &mut impl HostApp,
        coordinates: super::super::SurfaceCoordinates,
        dt_seconds: f32,
    ) -> Result<(), HostError> {
        let dt = if dt_seconds.is_finite() && dt_seconds > 0. {
            dt_seconds
        } else {
            0.
        };
        let now = match self.headless_clock.as_mut() {
            Some(clock) => {
                if dt > 0. {
                    *clock += Duration::from_secs_f32(dt);
                }
                *clock
            }
            None => *self.headless_clock.insert(Instant::now()),
        };
        self.step_dock_frame_inner(app, coordinates, now, dt, |_, _, _, _, _| {
            Ok(FrameRequests::default())
        })
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn step_dock_frame_inner<A: HostApp>(
        &mut self,
        app: &mut A,
        coordinates: super::super::SurfaceCoordinates,
        now: Instant,
        dt: f32,
        before: impl FnMut(
            &mut A,
            SurfaceId,
            &mut HostedSurface,
            SurfaceFrameInput,
            &mut TextLayoutCache,
        ) -> Result<FrameRequests, HostError>,
    ) -> Result<(), HostError> {
        let mapping = coordinates.mapping();
        let environment = super::super::HostEnvironment {
            theme: self.config.theme,
            ..Default::default()
        };
        app.dock_environment(&environment);
        let dock = self.dock.as_mut().ok_or(HostError::Dock)?;
        let palette = dock.chrome_theme(app, &environment);
        let solved = dock
            .prepare_with_theme(
                app,
                &mut self.text,
                mapping.logical_size(),
                mapping.scale(),
                palette,
            )
            .inspect_err(|_| dock.titles.clear(&mut self.text))?;
        let mut commands = Vec::new();
        let mut pending_siblings = Vec::new();
        let mut actions = RedrawActions {
            profiler: &mut self.profiler,
            services: (
                &mut self.clipboard,
                &mut self.on_action,
                &mut self.rendering.uploads,
            )
                .into(),
            commands: &mut commands,
        };
        let composed = compose_dock_panes(
            (
                dock,
                &solved,
                DockComposeFrame {
                    mapping,
                    now,
                    palette,
                    #[cfg(feature = "backend-cpu")]
                    track_damage: false,
                    #[cfg(feature = "backend-cpu")]
                    mapping_matches: false,
                },
            ),
            (&mut self.surfaces, app),
            (&mut self.text, &mut actions, &mut pending_siblings),
            |pane, surface, ui, app| {
                if dt > 0. && !ui.virtual_clock_active() && ui.tree.window_has_focus(ui.root) {
                    ui.tree.tick_caret(dt);
                }
                let mut input = super::super::window::pane_frame_input(pane, ui, dt, mapping);
                environment.sync(surface, ui, app, &mut input, coordinates);
                input
            },
            || {},
            before,
        );
        let composed = match composed {
            Ok(composed) => composed,
            Err(err) => {
                retain_undelivered_siblings(&mut self.surfaces, pending_siblings);
                return Err(err);
            }
        };
        if let Err(err) = dock.admit_presentation(&solved) {
            composed.abort(&mut dock.staged_panes);
            retain_undelivered_siblings(&mut self.surfaces, pending_siblings);
            return Err(err);
        }
        dock.commit_presentation(solved, mapping);
        composed.commit(&mut self.surfaces, &mut dock.staged_panes);
        for sibling in pending_siblings {
            if let Some((ui, _)) = self.surfaces.get_mut(&sibling) {
                ui.pane.sibling();
            }
        }
        for command in commands {
            if let HostCommand::Redraw(target) = command
                && let Some((ui, _)) = self.surfaces.get_mut(&target)
            {
                ui.pane.redraw();
            }
        }
        Ok(())
    }

    pub(super) fn wake_texture_consumers(&mut self) {
        let uploads = &self.rendering.uploads;
        let revision = uploads.revision();
        if self.texture_wake_revision == revision {
            return;
        }
        self.texture_wake_revision = revision;
        for (&id, window) in &self.windows {
            if window.retiring || window.texture_revision == revision {
                continue;
            }
            let list = self
                .dock
                .as_ref()
                .filter(|_| id == HostWindowId::PRIMARY)
                .map(|dock| &dock.list)
                .or_else(|| {
                    window
                        .pending
                        .or(window.active)
                        .and_then(|surface| self.surfaces.get(&surface))
                        .map(|(ui, _)| &ui.list)
                });
            if list.is_some_and(|list| uploads.has_updates_for(list, window.texture_revision)) {
                window.request_redraw();
            }
        }
    }
}

#[cfg(any(
    test,
    feature = "external-driver",
    feature = "backend-cpu",
    feature = "backend-wgpu"
))]
impl RedrawActions<'_> {
    pub(in crate::session) fn admit(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        app: &mut impl HostApp,
        text: &mut TextLayoutCache,
        input: SurfaceFrameInput,
        now: Instant,
    ) -> Result<FrameClockSample, HostError> {
        let _flush = ProfileGuard::new(profile_sink(self.profiler), ProfileSpan::Flush);
        let clock = ui.native_frame_clock(input.delta_seconds, now);
        let mut response = InputResponse::default();
        #[cfg(feature = "devtools")]
        let bindings = ui.inspector.begin_frame();
        let effects = publish_host_effects(
            app,
            surface,
            ui,
            &mut response,
            text,
            Some((input.with_wall_clock(clock), clock)),
        )?;
        #[cfg(feature = "devtools")]
        ui.inspector.bindings_finished(bindings);
        let error =
            if effects.actions.is_empty() && effects.cues.is_empty() && !effects.has_settlements {
                effects.error
            } else {
                let (commands, error) = deliver_host_effects(
                    app,
                    self.services.reborrow(),
                    ActionDelivery {
                        surface,
                        ui,
                        event: None,
                        response: &mut response,
                        text,
                    },
                    effects,
                );
                self.commands.extend(commands);
                error
            };
        if let Some(error) = error {
            return Err(error);
        }
        Ok(clock)
    }
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
struct PaneFrame {
    surface: SurfaceId,
    pane: fret_dockspace::PanePlacement,
    mapping: fret_render::SurfaceMapping,
    input: SurfaceFrameInput,
    now: Instant,
    #[cfg(feature = "backend-cpu")]
    track_damage: bool,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
struct PaneOutput {
    next: bool,
    siblings: Vec<SurfaceId>,
    commit: Option<super::super::scheduling::StagedPaneCommit>,
    #[cfg(feature = "backend-cpu")]
    damage: DamageRegion,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) struct ComposedDock {
    panes: super::super::scheduling::StagedDockPanes,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
impl ComposedDock {
    pub(super) fn commit(
        mut self,
        surfaces: &mut Surfaces,
        pool: &mut super::super::scheduling::StagedDockPanes,
    ) {
        for surface in self.panes.reused.drain(..) {
            if let Some((ui, _)) = surfaces.get_mut(&surface) {
                ui.commit_pane(None);
            }
        }
        for (surface, commit) in self.panes.redrawn.drain(..) {
            if let Some((ui, _)) = surfaces.get_mut(&surface) {
                ui.commit_pane(Some(commit));
            }
        }
        *pool = self.panes;
    }

    pub(super) fn abort(mut self, pool: &mut super::super::scheduling::StagedDockPanes) {
        self.panes.clear();
        *pool = self.panes;
    }
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
fn retain_undelivered_siblings(surfaces: &mut Surfaces, siblings: Vec<SurfaceId>) {
    for sibling in siblings {
        if let Some((ui, _)) = surfaces.get_mut(&sibling) {
            ui.pane.sibling();
        }
    }
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
struct DockComposeFrame {
    mapping: fret_render::SurfaceMapping,
    now: Instant,
    palette: super::super::DockChromeTheme,
    #[cfg(feature = "backend-cpu")]
    track_damage: bool,
    #[cfg(feature = "backend-cpu")]
    mapping_matches: bool,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
impl PaneFrame {
    fn redraw<A: HostApp>(
        self,
        ui: &mut HostedSurface,
        app: &mut A,
        text: &mut TextLayoutCache,
        actions: &mut RedrawActions<'_>,
        before: impl FnOnce(
            &mut A,
            SurfaceId,
            &mut HostedSurface,
            SurfaceFrameInput,
            &mut TextLayoutCache,
        ) -> Result<FrameRequests, HostError>,
    ) -> Result<PaneOutput, HostError> {
        let Self {
            surface,
            pane,
            mapping,
            mut input,
            now,
            #[cfg(feature = "backend-cpu")]
            track_damage,
        } = self;
        let Some(update) = ui.begin_pane(surface, app, pane, mapping, text.font_scope(), now)
        else {
            ui.tree.clear_surface_reveal_snap(ui.root);
            return Ok(PaneOutput {
                next: false,
                siblings: Vec::new(),
                commit: None,
                #[cfg(feature = "backend-cpu")]
                damage: DamageRegion::EMPTY,
            });
        };
        #[cfg(feature = "backend-cpu")]
        let previous_revision = ui.list.revision();
        input.force_extract |= update.force_extract;
        #[cfg(feature = "devtools")]
        ui.inspector.clear_batches(&mut ui.tree, ui.root);
        #[cfg(feature = "backend-cpu")]
        if track_damage {
            ui.paint_cache.enable_damage_tracking();
        }
        let _ = ui.tree.admit_anim_frame_requests(ui.root);
        let (frame, requests) = ui.with_redraw_epoch(|ui| {
            let clock = actions.admit(surface, ui, app, text, input, now)?;
            layout_for_redraw(
                ui,
                surface,
                input,
                text,
                app,
                profile_sink(actions.profiler),
            )?;
            let revision = ui.store.value_revision();
            let requests = before(app, surface, ui, input, text)?;
            ui.request_publication_after(revision);
            let frame = finish_surface_frame(
                ui,
                surface,
                input,
                clock,
                text,
                app,
                profile_sink(actions.profiler),
            )?;
            Ok::<_, HostError>((frame, requests))
        })?;

        #[cfg(feature = "backend-cpu")]
        let damage = if track_damage {
            cpu_frame_damage(
                ui,
                frame,
                input.force_extract || !frame.repainted && ui.list.revision() != previous_revision,
            )
        } else {
            DamageRegion::EMPTY
        };

        let next = redraw_after_frame(ui, requests.redraw, frame);
        let commit = Some(ui.stage_pane(update, next, frame.repainted));
        Ok(PaneOutput {
            next,
            siblings: requests.siblings,
            commit,
            #[cfg(feature = "backend-cpu")]
            damage,
        })
    }
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
fn compose_dock_panes<A: HostApp>(
    (dock, surface, frame): (&mut DockContainer, &SolvedWindow, DockComposeFrame),
    (surfaces, app): (&mut Surfaces, &mut A),
    (text, actions, siblings): (
        &mut TextLayoutCache,
        &mut RedrawActions<'_>,
        &mut Vec<SurfaceId>,
    ),
    mut prepare_pane: impl FnMut(
        fret_dockspace::PanePlacement,
        SurfaceId,
        &mut HostedSurface,
        &mut A,
    ) -> SurfaceFrameInput,
    mut on_request_redraw: impl FnMut(),
    mut before: impl FnMut(
        &mut A,
        SurfaceId,
        &mut HostedSurface,
        SurfaceFrameInput,
        &mut TextLayoutCache,
    ) -> Result<FrameRequests, HostError>,
) -> Result<ComposedDock, HostError> {
    let mut list = std::mem::take(&mut dock.list);
    let mut titles = std::mem::take(&mut dock.titles);
    let mut staged = std::mem::take(&mut dock.staged_panes);
    staged.clear();
    #[cfg(feature = "backend-wgpu")]
    let mut slots = std::mem::take(&mut dock.slot_placements);
    #[cfg(feature = "backend-wgpu")]
    slots.clear();
    list.clear();
    list.set_font_scope(text.font_scope());
    let mapping = frame.mapping;
    #[cfg(feature = "backend-cpu")]
    let track_damage = frame.track_damage;
    #[cfg(feature = "backend-cpu")]
    let mut chrome = track_damage.then(|| {
        dock.cpu_damage
            .begin(frame.mapping_matches, list.font_scope());
        std::mem::take(dock.cpu_damage.chrome())
    });
    let result = compose_surface(&mut list, mapping, |list| {
        paint_dock_window(
            surface,
            &mut Painter {
                list,
                text,
                titles: &mut titles,
                strips: surface.strips(),
                layout: Some(surface.layout()),
                scale: mapping.scale(),
                palette: frame.palette,
                #[cfg(feature = "backend-cpu")]
                chrome: chrome.as_mut(),
                pane: |pane: fret_dockspace::PanePlacement,
                       list: &mut DrawList,
                       text: &mut TextLayoutCache| {
                    let surface = surface.surface_id(dock, pane.item);
                    let was_hidden = dock.placement(surface).is_none();
                    let (ui, _) = surfaces
                        .get_mut(&surface)
                        .ok_or(HostError::MissingSurface(surface))?;
                    if was_hidden || ui.pane.is_unpainted() {
                        ui.tree.mark_surface_reveal_snap(ui.root);
                    }
                    app.prepare_surface(surface, ui);
                    let input = prepare_pane(pane, surface, ui, app);
                    #[cfg(feature = "backend-cpu")]
                    let previous_revision = ui.list.revision();
                    let output = PaneFrame {
                        surface,
                        pane,
                        mapping,
                        input,
                        now: frame.now,
                        #[cfg(feature = "backend-cpu")]
                        track_damage,
                    }
                    .redraw(ui, app, text, actions, &mut before)?;
                    siblings.extend(output.siblings.into_iter().filter(|id| *id != surface));
                    if output.next {
                        on_request_redraw();
                    }
                    match output.commit {
                        Some(commit) => staged.redrawn.push((surface, commit)),
                        None => staged.reused.push(surface),
                    }
                    #[cfg(feature = "backend-cpu")]
                    if track_damage {
                        dock.cpu_damage.pane(
                            pane,
                            ui.paint_identity(surface),
                            previous_revision,
                            &ui.list,
                            output.damage,
                        );
                    }
                    if ui.list.font_scope().namespace == list.font_scope().namespace {
                        // The host's resolver keeps issued font IDs live across revisions.
                        list.set_font_scope(ui.list.font_scope());
                    }
                    compose_pane(list, &ui.list, pane, |id| {
                        #[cfg(feature = "backend-wgpu")]
                        {
                            let placement = slots.len() as u32;
                            slots.push((surface, id));
                            placement
                        }
                        #[cfg(not(feature = "backend-wgpu"))]
                        id
                    })?;
                    Ok(())
                },
            },
        )
    });
    list.set_font_scope(text.font_scope());
    #[cfg(feature = "backend-cpu")]
    if track_damage {
        dock.cpu_damage.finish_fonts(list.font_scope());
    }
    dock.list = list;
    dock.titles = titles;
    #[cfg(feature = "backend-cpu")]
    if let Some(chrome) = chrome {
        *dock.cpu_damage.chrome() = chrome;
    }
    #[cfg(feature = "backend-wgpu")]
    {
        dock.slot_placements = slots;
    }
    match result {
        Ok(()) => Ok(ComposedDock { panes: staged }),
        Err(err) => {
            staged.clear();
            dock.staged_panes = staged;
            Err(err)
        }
    }
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
fn compose_dock<A: HostApp>(
    dock: &mut DockContainer,
    surface: &SolvedWindow,
    window: &mut NativeWindow,
    (surfaces, app): (&mut Surfaces, &mut A),
    (text, actions, siblings): (
        &mut TextLayoutCache,
        &mut RedrawActions<'_>,
        &mut Vec<SurfaceId>,
    ),
    before: impl FnMut(
        &mut A,
        SurfaceId,
        &mut HostedSurface,
        SurfaceFrameInput,
        &mut TextLayoutCache,
    ) -> Result<FrameRequests, HostError>,
) -> Result<ComposedDock, HostError> {
    let (now, dt) = sample_frame_clock(&mut window.frame, Instant::now());
    let mapping = window.coordinates.mapping();
    let palette = dock.chrome_theme(app, &window.environment);
    let mut request_redraw = false;
    let composed = compose_dock_panes(
        (
            dock,
            surface,
            DockComposeFrame {
                mapping,
                now,
                palette,
                #[cfg(feature = "backend-cpu")]
                track_damage: window.cpu.is_some(),
                #[cfg(feature = "backend-cpu")]
                mapping_matches: window.dock_mapping == Some(mapping),
            },
        ),
        (surfaces, app),
        (text, actions, siblings),
        |pane, surface, ui, app| {
            if window.active == Some(surface) && !ui.virtual_clock_active() {
                window.caret_clock.tick(ui, now);
            }
            let mut input = window.pane_input(pane, ui, dt, mapping);
            window.sync_surface_environment(surface, ui, app, &mut input);
            input
        },
        || request_redraw = true,
        before,
    )?;
    if request_redraw {
        window.request_redraw();
    }
    Ok(composed)
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
fn sample_frame_clock(previous: &mut Option<Instant>, now: Instant) -> (Instant, f32) {
    let clock = crate::driver_core::sequential_frame_clock(previous, now);
    (clock.real, clock.sim_delta.as_secs_f32())
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
fn layout_for_redraw(
    ui: &mut HostedSurface,
    surface: SurfaceId,
    input: SurfaceFrameInput,
    text: &mut TextLayoutCache,
    app: &mut impl HostApp,
    profiler: Option<&mut dyn ProfilerSink>,
) -> Result<(), HostError> {
    #[cfg(feature = "devtools")]
    let started = ui.inspector.measure();
    let _layout = ProfileGuard::new(profiler, ProfileSpan::Layout);
    let result = ui.layout_with_app(surface, input, text, app);
    #[cfg(feature = "devtools")]
    ui.inspector.layout_finished(started);
    result
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
fn finish_surface_frame(
    ui: &mut HostedSurface,
    surface: SurfaceId,
    input: SurfaceFrameInput,
    clock: FrameClockSample,
    text: &mut TextLayoutCache,
    app: &mut impl HostApp,
    profiler: Option<&mut dyn ProfilerSink>,
) -> Result<SurfaceFrameResult, HostError> {
    let input = input.with_wall_clock(clock);
    ui.finish_app_frame(surface, input, clock, text, app, profiler)
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
fn begin_window_frame(
    window: &mut NativeWindow,
    surface: SurfaceId,
    ui: &mut HostedSurface,
    app: &mut impl HostApp,
    text: &mut TextLayoutCache,
    actions: &mut RedrawActions<'_>,
) -> Result<(SurfaceFrameInput, FrameClockSample), HostError> {
    if window.pending == Some(surface) {
        ui.tree.mark_surface_reveal_snap(ui.root);
    }
    app.prepare_surface(surface, ui);
    let _ = ui.tree.admit_anim_frame_requests(ui.root);
    let (now, dt) = sample_frame_clock(&mut window.frame, Instant::now());
    // The source window owns the clock until a pending presentation is accepted.
    if window.active == Some(surface) && !ui.virtual_clock_active() {
        window.caret_clock.tick(ui, now);
    }
    let mut input = window.frame_input(ui, dt);
    window.sync_surface_environment(surface, ui, app, &mut input);
    let clock = actions.admit(surface, ui, app, text, input, now)?;
    input.force_extract = window.extracted != Some(ui.paint_identity(surface));
    if input.force_extract {
        window.invalidate_popout();
    }
    if input.force_extract && window.popup.is_none() {
        layout_for_redraw(
            ui,
            surface,
            input,
            text,
            app,
            profile_sink(actions.profiler),
        )?;
    }
    Ok((input, clock))
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
fn step_window_frame(
    window: &mut NativeWindow,
    surface: SurfaceId,
    ui: &mut HostedSurface,
    app: &mut impl HostApp,
    text: &mut TextLayoutCache,
    frame: (&mut SurfaceFrameInput, FrameClockSample),
    profiler: Option<&mut dyn ProfilerSink>,
) -> Result<SurfaceFrameResult, HostError> {
    let result = step_surface_frame(
        &mut window.extracted,
        surface,
        ui,
        app,
        text,
        frame,
        profiler,
    )
    .inspect_err(|_| window.invalidate_popout())?;
    if let Some(live) = &window.popout_titlebar {
        let next = app
            .layout_popout_titlebar(surface, ui, window.coordinates)
            .filter(|bar| bar.height() > 0.);
        if live.current() != next {
            window.titlebar.reset();
        }
        live.publish(next, window.coordinates.pixels, window.coordinates.dpi());
    }
    window.set_ui_cursor(ui.cursor_with_app(surface, app));
    Ok(result)
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
fn step_surface_frame(
    extracted: &mut Option<SurfacePaintIdentity>,
    surface: SurfaceId,
    ui: &mut HostedSurface,
    app: &mut impl HostApp,
    text: &mut TextLayoutCache,
    (input, clock): (&mut SurfaceFrameInput, FrameClockSample),
    profiler: Option<&mut dyn ProfilerSink>,
) -> Result<SurfaceFrameResult, HostError> {
    // The application's before-frame hook can replace the tree or root.
    let identity = ui.paint_identity(surface);
    input.force_extract |= *extracted != Some(identity);
    let result = finish_surface_frame(ui, surface, *input, clock, text, app, profiler)?;
    *extracted = Some(identity);
    Ok(result)
}

#[cfg(feature = "backend-cpu")]
fn cpu_frame_damage(ui: &HostedSurface, result: SurfaceFrameResult, force: bool) -> DamageRegion {
    if force {
        DamageRegion::FULL
    } else if result.repainted {
        ui.paint_cache.damage_region()
    } else {
        DamageRegion::EMPTY
    }
}

#[cfg(feature = "backend-wgpu")]
fn sync_gpu_uploads(
    gpu: &mut super::super::SharedGpuContext,
    uploads: &crate::TextureUploads,
    profiler: Option<&mut dyn ProfilerSink>,
) -> Result<(), HostError> {
    let _prepare = ProfileGuard::new(profiler, ProfileSpan::Prepare);
    gpu.sync_uploads(uploads)?;
    Ok(())
}

#[cfg(feature = "backend-wgpu")]
fn validate_submission(
    errors: &DeviceErrorState,
    validate: impl FnOnce() -> Option<HostError>,
) -> Result<bool, HostError> {
    let Some(error) = errors.if_live(validate) else {
        return Ok(false);
    };
    if errors.is_lost() {
        return Ok(false);
    }
    error.map_or(Ok(true), Err)
}

#[cfg(feature = "backend-wgpu")]
struct WindowEncoder<'a> {
    encoder: wgpu::CommandEncoder,
    scopes: &'a mut Option<GpuErrorScopes>,
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    errors: &'a std::sync::Arc<DeviceErrorState>,
    submissions: &'a mut WindowSubmissions,
    staging: &'a mut fret_wgpu::StagingRing,
}

#[cfg(feature = "backend-wgpu")]
struct WindowDraw<'a> {
    profiler: Option<&'a mut dyn ProfilerSink>,
    pass: &'a mut UiPassState,
    texture: &'a wgpu::Texture,
    clear_color: wgpu::Color,
    list: &'a DrawList,
    screen: fret_render::UiSurface,
    fonts: &'a TextLayoutCache,
}

#[cfg(feature = "backend-wgpu")]
struct SubmittedWindow {
    #[cfg(feature = "devtools")]
    upload: Duration,
    #[cfg(feature = "devtools")]
    prepare: Option<Result<(), fret_devtools::RendererPrepareFallback>>,
}

#[cfg(feature = "backend-wgpu")]
fn recorded_frame(
    pass: &UiPassState,
    schedule: &mut SurfaceSchedule,
    continuous: &mut bool,
) -> FrameStats {
    *continuous |= schedule.defer_glyphs(pass.glyph_atlas_pressure(), Instant::now());
    pass.last_stats()
}

#[cfg(all(feature = "backend-wgpu", feature = "devtools"))]
fn renderer_stats_snapshot(stats: FrameStats) -> fret_devtools::RendererStatsSnapshot {
    use fret_wgpu::BatchBreakReason;

    let instances = [
        stats.quad_instances,
        stats.glyph_instances,
        stats.sprite_instances,
        stats.external_textures,
        stats.custom_materials,
    ]
    .into_iter()
    .map(u64::from)
    .sum();
    let batch_breaks = [
        BatchBreakReason::PipelineKind,
        BatchBreakReason::TextureOrAtlasPage,
        BatchBreakReason::OverlapOrder,
        BatchBreakReason::TransformChange,
        BatchBreakReason::Barrier,
        BatchBreakReason::HardwareScissor,
    ]
    .into_iter()
    .map(|reason| u64::from(stats.batch_breaks.count(reason)))
    .sum();
    fret_devtools::RendererStatsSnapshot::default().with(|snapshot| {
        snapshot.instances = instances;
        snapshot.draw_calls = stats.draw_calls;
        snapshot.batch_breaks = batch_breaks;
        snapshot.viewport_pixels = stats.viewport_pixels;
        snapshot.estimated_shaded_pixels = stats.estimated_shaded_pixels;
        snapshot.estimated_overdraw_thousandths = stats.estimated_overdraw_thousandths;
        snapshot.pass_pixel_traffic = stats.pass_pixel_traffic;
        snapshot.glyph_atlas_pages = stats.atlas_pages;
        snapshot.glyph_atlas_bytes = stats.atlas_bytes;
        snapshot.peak_offscreen_attachment_bytes = stats.peak_offscreen_attachment_bytes;
        snapshot.layer_attachment_bytes = stats.layer_attachment_bytes;
        snapshot.backdrop_attachment_bytes = stats.backdrop_attachment_bytes;
        snapshot.peak_vram_estimate_bytes = stats.peak_vram_estimate_bytes;
        snapshot.backdrop_copy_bytes = stats.backdrop_copy_bytes;
        snapshot.deferred_glyph_rasters = stats.deferred_glyph_rasters;
        snapshot.glyph_evictions = stats.glyph_evictions;
        snapshot.reclaimed_atlas_tiles = stats.reclaimed_tiles;
        snapshot.custom_materials = stats.custom_materials;
    })
}

#[cfg(feature = "backend-wgpu")]
impl WindowEncoder<'_> {
    fn record_and_submit(
        self,
        renderer: &mut fret_wgpu::WgpuUiRenderer,
        #[cfg(feature = "vello")] prepass: fret_wgpu::VelloPrepass<'_>,
        draw: WindowDraw<'_>,
        trace: impl FnOnce(&StagingUploadToken<'_>),
        slots: impl for<'pass> FnMut(fret_wgpu::RenderSlotCall, &mut wgpu::RenderPass<'pass>),
    ) -> Result<Option<SubmittedWindow>, HostError> {
        let submit = |renderer: &mut fret_wgpu::WgpuUiRenderer| {
            self.submit_ring(renderer, draw, trace, slots)
        };
        #[cfg(feature = "vello")]
        return renderer.submit_ring_with_vello(prepass, submit);
        #[cfg(not(feature = "vello"))]
        submit(renderer).map(|result| result.map(|(_, frame)| frame))
    }

    fn submit_ring(
        self,
        renderer: &mut fret_wgpu::WgpuUiRenderer,
        draw: WindowDraw<'_>,
        trace: impl FnOnce(&StagingUploadToken<'_>),
        slots: impl for<'pass> FnMut(fret_wgpu::RenderSlotCall, &mut wgpu::RenderPass<'pass>),
    ) -> Result<Option<(wgpu::SubmissionIndex, SubmittedWindow)>, HostError> {
        let Self {
            mut encoder,
            scopes,
            device,
            queue,
            errors,
            submissions,
            staging,
        } = self;
        let WindowDraw {
            profiler,
            pass,
            texture,
            clear_color,
            list,
            screen,
            fonts,
        } = draw;
        let result = (|| {
            #[cfg(feature = "devtools")]
            let upload_started = Instant::now();
            let mut phase = ProfileGuard::new(profiler, ProfileSpan::Prepare);
            staging.begin_frame().map_err(RenderError::from)?;
            pass.use_host_surface_debug_labels();
            let staged = {
                let mut frame_encoder =
                    EncoderDebugGroup::new(&mut encoder, debug_labels::GROUP_HOST_UPLOAD);
                renderer.prepare_ring(
                    pass,
                    list,
                    PassTargetKey::new(texture.format()),
                    screen,
                    FrameRingUpload {
                        encoder: &mut frame_encoder,
                        ring: staging,
                    },
                    fret_wgpu::PrepareConfig::new()
                        .with_fonts(fonts)
                        .with_attachment_extent([texture.width(), texture.height()]),
                )?
            };
            #[cfg(feature = "devtools")]
            let upload = upload_started.elapsed();
            #[cfg(feature = "devtools")]
            let prepare = staged
                .prepare_reuse_outcome()
                .map(super::super::inspector::renderer_prepare_attribution);
            trace(&staged);
            let index =
                staged.submit_with_recording(|renderer, state| -> Result<_, HostError> {
                    phase.transition(ProfileSpan::Record);
                    let layers = {
                        let mut frame_encoder =
                            EncoderDebugGroup::new(&mut encoder, debug_labels::GROUP_HOST_FRAME);
                        WindowGpu::record_staged(
                            renderer,
                            state,
                            FrameRingUpload {
                                encoder: &mut frame_encoder,
                                ring: staging,
                            },
                            texture,
                            clear_color,
                            slots,
                        )?
                    };
                    drop(phase);
                    let index =
                        submit_encoder(submissions, (device, queue), errors, scopes, encoder)?;
                    if let Some(index) = &index {
                        layers.submitted(index);
                    }
                    Ok(index)
                })?;
            Ok(index.map(|index| {
                (
                    index,
                    SubmittedWindow {
                        #[cfg(feature = "devtools")]
                        upload,
                        #[cfg(feature = "devtools")]
                        prepare,
                    },
                )
            }))
        })();
        // The encoder and all unacknowledged tokens are dropped before recycling.
        if !matches!(result, Ok(Some(_))) {
            staging.abort_unsubmitted();
        }
        if matches!(
            result,
            Err(HostError::Render(RenderError::Staging(
                StagingError::DeviceLost
            )))
        ) || !errors.is_lost() && staging.recall().is_err()
        {
            errors.request_recovery("staging ring device lost");
        }
        if errors.is_lost() {
            staging.mark_device_lost();
            return Ok(None);
        }
        result
    }
}

#[cfg(feature = "backend-wgpu")]
fn submit_encoder(
    submissions: &mut WindowSubmissions,
    (device, queue): (&wgpu::Device, &wgpu::Queue),
    errors: &std::sync::Arc<DeviceErrorState>,
    scopes: &mut Option<GpuErrorScopes>,
    encoder: wgpu::CommandEncoder,
) -> Result<Option<wgpu::SubmissionIndex>, HostError> {
    let Some(command_buffer) = errors.if_live(|| encoder.finish()) else {
        return Ok(None);
    };
    if !validate_encoding(errors, scopes)? {
        return Ok(None);
    }
    let scopes = GpuErrorScopes::new(device);
    let index = submissions.submit(queue, command_buffer);
    // A rejected command buffer can still return a submission index.
    Ok(validate_scopes(errors, scopes)?.then_some(index))
}

#[cfg(feature = "backend-wgpu")]
fn validate_encoding(
    errors: &std::sync::Arc<DeviceErrorState>,
    scopes: &mut Option<GpuErrorScopes>,
) -> Result<bool, HostError> {
    match scopes.take() {
        Some(scopes) => validate_scopes(errors, scopes),
        None => Ok(!errors.is_lost()),
    }
}

#[cfg(feature = "backend-wgpu")]
fn validate_scopes(
    errors: &std::sync::Arc<DeviceErrorState>,
    scopes: GpuErrorScopes,
) -> Result<bool, HostError> {
    // Release the scopes in stack order even when loss suppresses the result.
    let error = scopes.resolve();
    validate_submission(errors, || match error {
        Some(wgpu::Error::OutOfMemory { .. }) => {
            errors.request_recovery("out of memory while encoding or submitting a window frame");
            None
        }
        error => error.map(gpu_error),
    })
}

#[cfg(feature = "backend-wgpu")]
fn acquire_window_texture(
    window: &mut NativeWindow,
    gpu: &mut super::super::SharedGpuContext,
) -> Result<Option<(wgpu::SurfaceTexture, GpuErrorScopes)>, HostError> {
    use wgpu::CurrentSurfaceTexture as Acquire;

    let Some(graphics) = &window.gpu else {
        return Ok(None);
    };
    #[cfg(test)]
    {
        window.gpu_acquires += 1;
    }
    #[cfg(test)]
    let injected = window.next_acquire_override.take();
    #[cfg(not(test))]
    let injected: Option<SurfaceAcquireOutcome> = None;
    let (scopes, (outcome, frame)) = if let Some(outcome) = injected {
        (None, (outcome, None))
    } else {
        // wgpu reports acquisition OOM through the error scope and device loss via its observer.
        let mut scopes = Some(GpuErrorScopes::new(&gpu.device));
        let acquired = graphics.surface.get_current_texture();
        let error = (!matches!(acquired, Acquire::Success(_) | Acquire::Suboptimal(_)))
            .then(|| scopes.take().and_then(GpuErrorScopes::resolve))
            .flatten();
        let result = match (acquired, error) {
            _ if gpu.errors.is_lost() => {
                let _ = scopes.take().and_then(GpuErrorScopes::resolve);
                (SurfaceAcquireOutcome::DeviceLost, None)
            }
            (_, Some(wgpu::Error::OutOfMemory { .. })) => {
                (SurfaceAcquireOutcome::OutOfMemory, None)
            }
            (_, Some(error)) => return Err(gpu_error(error)),
            (Acquire::Success(frame), None) => (SurfaceAcquireOutcome::Ok, Some(frame)),
            (Acquire::Suboptimal(frame), None) => (SurfaceAcquireOutcome::Suboptimal, Some(frame)),
            (Acquire::Timeout, None) => (SurfaceAcquireOutcome::Timeout, None),
            (Acquire::Occluded, None) => (SurfaceAcquireOutcome::Occluded, None),
            (Acquire::Outdated, None) => (SurfaceAcquireOutcome::Outdated, None),
            (Acquire::Lost, None) => (SurfaceAcquireOutcome::SurfaceLost, None),
            (Acquire::Validation, None) => {
                return Err(gpu_error("invalid surface configuration"));
            }
        };
        (scopes, result)
    };
    let now = Instant::now();
    let action = window.surface_schedule.advance(outcome, now);
    match action {
        BackoffAction::Present | BackoffAction::PresentThenRetryReconfigureAfter(_) => {}
        BackoffAction::PresentAndReconfigureImmediate | BackoffAction::ReconfigureImmediate => {
            window.request_redraw();
        }
        BackoffAction::RetryAfter(_) => {
            window.pacing.reset();
            if outcome == SurfaceAcquireOutcome::SurfaceLost {
                window.gpu = None;
            }
        }
        BackoffAction::RecreateSurface => {
            window.gpu = None;
            window.request_redraw();
        }
        BackoffAction::SuspendUntilVisible => {
            window.pacing.reset();
            if !window.revealed && window.window.is_visible() != Some(true) {
                window.reveal();
                window.request_redraw();
            } else {
                window.occluded = true;
            }
        }
        BackoffAction::RecreateDevice => {
            gpu.errors
                .request_recovery("surface acquisition requires GPU recovery");
            gpu.staging.mark_device_lost();
        }
    }
    Ok(frame.zip(scopes))
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
fn redraw_after_frame(
    ui: &mut HostedSurface,
    policy: RedrawPolicy,
    frame: SurfaceFrameResult,
) -> bool {
    let requested = ui.tree.take_anim_frame_request();
    requested
        || policy == RedrawPolicy::Continuous
        || frame.motion_busy
        || ui.tree.has_active_animations()
        || ui.wake_demand(0).demand == WakeDemand::ContinuousFrame
}

#[cfg(feature = "backend-cpu")]
fn schedule_cpu_sim(window: &mut NativeWindow, continuous: bool) {
    // A retained software frame can have no pixel damage, so it cannot rely on
    // the presentation backend to pace the next step.
    window.sim_frame_at = continuous
        .then(|| window.frame.unwrap_or_else(Instant::now) + Duration::from_nanos(16_666_667));
}

pub(super) fn window_control_timer(
    id: HostWindowId,
    active: Option<SurfaceId>,
    dock: Option<&super::super::docking::DockContainer>,
    surfaces: &super::super::Surfaces,
    now: Instant,
) -> (bool, Option<Instant>) {
    let surface = |id| surfaces.get(&id).map(|(ui, _)| ui.as_ref());
    if id == HostWindowId::PRIMARY
        && let Some(dock) = dock
    {
        let visible = dock
            .presented
            .iter()
            .flat_map(|frame| frame.surface.all_panes());
        control_timer_redraw(
            visible.filter_map(|pane| surface(dock.surface(pane.item))),
            now,
        )
    } else {
        control_timer_redraw(active.and_then(surface), now)
    }
}

fn control_timer_redraw<'a>(
    surfaces: impl IntoIterator<Item = &'a HostedSurface>,
    now: Instant,
) -> (bool, Option<Instant>) {
    let mut continuous = false;
    let next = surfaces
        .into_iter()
        .filter_map(|ui| {
            let demand = ui.wake_demand(ui.control_clock_ns(now)).demand;
            if demand == WakeDemand::ContinuousFrame || ui.store.has_pending_fallback() {
                continuous = true;
                return None;
            }
            ui.instant_at_deadline(demand)
                .or_else(|| ui.control_timer_deadline(now))
        })
        .min();
    if continuous || next.is_some_and(|deadline| deadline <= now) {
        (true, None)
    } else {
        (false, next)
    }
}

fn flush_surface_semantics(
    surface: SurfaceId,
    ui: &mut HostedSurface,
    app: &mut impl HostApp,
    text: &mut TextLayoutCache,
) -> Result<bool, HostError> {
    ui.flush_mounts_with_app(surface, None, text, app)?;
    Ok(ui.tree.has_dirty_visuals())
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) fn finish_presentation<H>(
    host: &mut H,
    settle: impl FnOnce(&mut H) -> bool,
    take_lock: impl FnOnce(&mut H) -> Option<bool>,
    apply_lock: impl FnOnce(&mut H, InputResponse),
) -> bool {
    if !settle(host) {
        return false;
    }
    if let Some(lock) = take_lock(host) {
        apply_lock(
            host,
            InputResponse::default().with(|response| response.pointer_lock = Some(lock)),
        );
    }
    true
}

impl<A: HostApp> Driver<A> {
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    fn settle_frame(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        surface: SurfaceId,
    ) -> bool {
        let previous_document = self.session.active_document_context();
        let activate = match self.accept_dock_window_frame(id, surface) {
            Ok(activate) => activate,
            Err(error) => {
                self.app.on_error(id, &error.to_string());
                self.drop_frame(event_loop, id);
                self.request_dock_redraw();
                return false;
            }
        };
        let host = &mut self.session;
        let Some(window) = live_window(&mut host.windows, id) else {
            return false;
        };
        if window
            .pending
            .take_if(|pending| *pending == surface)
            .is_some()
        {
            let previous = window.show(
                Some(surface),
                &mut host.surfaces,
                (&mut host.pointer_lock, id),
                Instant::now(),
            );
            window.reveal();
            if activate {
                window.activate();
            }
            if let Some(popup) = &mut window.popup
                && let Some((ui, _)) = host.surfaces.get(&surface)
            {
                popup.mark_presented(id, ui);
            }
            if let Some(previous) = previous.filter(|previous| *previous != surface) {
                self.suspend(event_loop, previous);
            }
            self.record_surface_presented(id, surface);
            self.record_document_activation(id, surface);
            self.publish_document_change(previous_document);
            self.activate_presented_popup(id);
            self.sync_window_input(event_loop, id);
        }
        true
    }

    pub(in crate::session) fn drop_frame(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
    ) {
        if self
            .session
            .windows
            .get(&id)
            .is_some_and(|window| window.pending.is_some())
        {
            self.session.revoke_window_close(id);
        }
        if self.recover_dock_window_frame(event_loop, id) {
            return;
        }
        let host = &mut self.session;
        if let Some(window) = live_window(&mut host.windows, id)
            && window.pending.take().is_some()
        {
            window.extracted = None;
            if window.active.is_some() {
                window.request_redraw();
            } else {
                host.retire(event_loop, id);
            }
        }
    }

    #[cfg(not(any(feature = "backend-cpu", feature = "backend-wgpu")))]
    pub(super) fn redraw(
        &mut self,
        _event_loop: &dyn ActiveEventLoop,
        _id: HostWindowId,
    ) -> Result<(), HostError> {
        Err(HostError::BackendUnavailable)
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn redraw(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
    ) -> Result<(), HostError> {
        #[cfg(feature = "backend-cpu")]
        let software = self.session.rendering.cpu.is_some();
        #[cfg(not(feature = "backend-cpu"))]
        let software = false;
        #[cfg(feature = "backend-wgpu")]
        if !software
            && self
                .session
                .rendering
                .gpu
                .as_ref()
                .is_none_or(|gpu| gpu.errors.is_lost())
        {
            return Ok(());
        }
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return Ok(());
        };
        if window.coordinates.pixels.contains(&0) || window.occluded {
            return Ok(());
        }
        #[cfg(feature = "backend-wgpu")]
        if !software {
            let now = Instant::now();
            if window.surface_schedule.configuration_rejected
                || window.surface_schedule.retry_at.is_some_and(|at| at > now)
                || window.window.is_minimized() == Some(true)
                || !window.admit_redraw(now)
            {
                return Ok(());
            }
            window.surface_schedule.retry_at = None;
        }
        if !self.sync_popup(event_loop, id, true) {
            return Ok(());
        }
        let admitted_surface = self.session.windows.get(&id).and_then(|window| {
            (id != HostWindowId::PRIMARY || self.session.dock.is_none())
                .then(|| window.pending.or(window.active))
                .flatten()
        });
        let mut commands = Vec::new();
        let result =
            self.redraw_admitted(event_loop, id, (software, admitted_surface), &mut commands);
        if let Some((ui, _)) = admitted_surface.and_then(|id| self.session.surfaces.get_mut(&id)) {
            ui.close_frame_epoch();
            #[cfg(feature = "devtools")]
            ui.inspector.abandon_frame();
        }
        self.commands(event_loop, commands);
        let blocked = self.session.modal_blocks_target(id, None);
        #[cfg(target_os = "windows")]
        let blocked = blocked || self.session.windows_ime_input_denied(id);
        let host = &mut self.session;
        if let Some(window) = live_window(&mut host.windows, id) {
            let mut ui = window
                .active
                .and_then(|surface| host.surfaces.get_mut(&surface).map(|(ui, _)| ui.as_mut()));
            if result.is_err()
                && let Some(ui) = ui.as_deref_mut()
            {
                let unlock = ui.tree.take_pointer_lock_request().filter(|&lock| !lock);
                let press = host.pointer_lock.scrub_press(id);
                apply_input_lock(&ui.tree, unlock, press, |lock, hide, fallback| {
                    host.pointer_lock
                        .widget(id, window, press, lock, hide, fallback)
                });
            }
            if blocked {
                window.retire_ime_session(ui);
            } else if result.is_ok() {
                if let (Some(surface), Some(ui)) = (window.active, ui.as_deref_mut()) {
                    self.app.sync_custom_ime(surface, ui, &mut host.text);
                }
                window.settle_ime(ui, &mut host.text);
            }
        }
        result
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    fn redraw_admitted(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        (software, surface): (bool, Option<SurfaceId>),
        commands: &mut Vec<HostCommand>,
    ) -> Result<(), HostError> {
        #[cfg(feature = "devtools")]
        let started = Instant::now();
        let host = &mut self.session;
        let Some(window) = live_window(&mut host.windows, id) else {
            return Ok(());
        };
        #[cfg(feature = "devtools")]
        let latency = FrameLatency {
            started,
            budget: window.update_refresh(started),
        };
        #[cfg(feature = "backend-wgpu")]
        let defer_gpu_admit = !software && window.popup.is_none();
        #[cfg(not(feature = "backend-wgpu"))]
        let defer_gpu_admit = false;
        // Defer non-popup GPU frame admission until a swapchain texture is acquired so
        // aborted redraws (e.g. Occluded/Outdated on first reveal) do not run Flush/Layout.
        let frame = if let Some(surface) = surface.filter(|_| !defer_gpu_admit) {
            let (ui, _) = host
                .surfaces
                .get_mut(&surface)
                .ok_or(HostError::MissingSurface(surface))?;
            let (input, clock) = begin_window_frame(
                window,
                surface,
                ui,
                &mut self.app,
                &mut host.text,
                &mut RedrawActions {
                    profiler: &mut host.profiler,
                    services: (
                        &mut host.clipboard,
                        &mut host.on_action,
                        &mut host.rendering.uploads,
                    )
                        .into(),
                    commands,
                },
            )?;
            let mut frame = AdmittedWindowFrame {
                surface,
                input,
                clock,
            };
            if window.popup.is_some() {
                if !self.sync_popup(event_loop, id, false) {
                    return Ok(());
                }
                let host = &mut self.session;
                let window =
                    live_window(&mut host.windows, id).ok_or(HostError::WindowUnavailable(id))?;
                let (ui, _) = host
                    .surfaces
                    .get(&surface)
                    .ok_or(HostError::MissingSurface(surface))?;
                frame.input = window.frame_input(ui, clock.dt_seconds);
                frame.input.force_extract = window.extracted != Some(ui.paint_identity(surface));
            }
            Some(frame)
        } else {
            None
        };
        #[cfg(feature = "backend-cpu")]
        if software {
            return self.redraw_cpu(
                event_loop,
                id,
                frame,
                commands,
                #[cfg(feature = "devtools")]
                latency,
            );
        }
        #[cfg(not(feature = "backend-cpu"))]
        let _ = software;
        #[cfg(feature = "backend-wgpu")]
        return self.redraw_gpu(
            event_loop,
            id,
            (frame, surface.filter(|_| defer_gpu_admit)),
            commands,
            #[cfg(feature = "devtools")]
            latency,
        );
        #[cfg(not(feature = "backend-wgpu"))]
        Err(HostError::BackendUnavailable)
    }

    #[cfg(feature = "backend-wgpu")]
    fn redraw_gpu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        (mut admitted, deferred): (Option<AdmittedWindowFrame>, Option<SurfaceId>),
        commands: &mut Vec<HostCommand>,
        #[cfg(feature = "devtools")] latency: FrameLatency,
    ) -> Result<(), HostError> {
        let host = &mut self.session;
        let (Some(window), Some(gpu)) = (
            live_window(&mut host.windows, id),
            host.rendering.gpu.as_mut(),
        ) else {
            return Ok(());
        };
        let pixels = window.coordinates.pixels;
        if window.gpu.is_none() {
            let instance = host
                .rendering
                .instance
                .as_ref()
                .ok_or(HostError::BackendUnavailable)?;
            let surface = match crate::surface::create_surface(instance, window.window.clone()) {
                Ok(surface) => surface,
                Err(error) => return self.recover_popup_presentation(event_loop, id, error.into()),
            };
            let size = window.window.surface_size();
            let result =
                WindowGpu::new_with_policy(surface, gpu, size.into(), window.swapchain_policy());
            let configured = window.surface_schedule.finish_configuration(
                result,
                &mut window.gpu,
                Instant::now(),
            );
            let graphics = match configured {
                Ok(Some(graphics)) => graphics,
                Ok(None) => return Ok(()),
                Err(error) => return self.recover_popup_presentation(event_loop, id, error),
            };
            window.install_gpu(graphics, size);
        }
        match window.configure_surface(gpu, Instant::now()) {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(error) => return self.recover_popup_presentation(event_loop, id, error),
        }
        let Some((frame, scopes)) = acquire_window_texture(window, gpu)? else {
            return Ok(());
        };
        let errors = gpu.errors.clone();
        let mut scopes = Some(scopes);
        let admitted = if let Some(surface) = deferred {
            match host
                .surfaces
                .get_mut(&surface)
                .ok_or(HostError::MissingSurface(surface))
            {
                Ok((ui, _)) => begin_window_frame(
                    window,
                    surface,
                    ui,
                    &mut self.app,
                    &mut host.text,
                    &mut RedrawActions {
                        profiler: &mut host.profiler,
                        services: (
                            &mut host.clipboard,
                            &mut host.on_action,
                            &mut host.rendering.uploads,
                        )
                            .into(),
                        commands,
                    },
                )
                .map(|(input, clock)| {
                    Some(AdmittedWindowFrame {
                        surface,
                        input,
                        clock,
                    })
                }),
                Err(error) => Err(error),
            }
        } else {
            if pixels != window.coordinates.pixels
                && let Some(admitted) = &mut admitted
                && let Some((ui, _)) = host.surfaces.get(&admitted.surface)
            {
                admitted.input = window.frame_input(ui, admitted.clock.dt_seconds);
            }
            Ok(admitted)
        };
        let result = match admitted {
            Ok(admitted) if id == HostWindowId::PRIMARY && host.dock.is_some() => {
                let _ = admitted;
                self.redraw_dock_wgpu(
                    event_loop,
                    frame,
                    &mut scopes,
                    commands,
                    #[cfg(feature = "devtools")]
                    latency,
                )
            }
            Ok(admitted) => self.redraw_wgpu(
                event_loop,
                id,
                admitted,
                frame,
                &mut scopes,
                #[cfg(feature = "devtools")]
                latency,
            ),
            Err(error) => {
                // Discard the unpresented texture before popping the frame's GPU error scopes.
                drop(frame);
                Err(error)
            }
        };
        // A renderer or application error can discard the encoder before submission.
        if !validate_encoding(&errors, &mut scopes)? {
            return Ok(());
        }
        result
    }

    #[cfg(feature = "backend-wgpu")]
    fn redraw_wgpu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        admitted: Option<AdmittedWindowFrame>,
        frame: wgpu::SurfaceTexture,
        scopes: &mut Option<GpuErrorScopes>,
        #[cfg(feature = "devtools")] latency: FrameLatency,
    ) -> Result<(), HostError> {
        let host = &mut self.session;
        let (Some(window), Some(gpu)) = (
            live_window(&mut host.windows, id),
            host.rendering.gpu.as_mut(),
        ) else {
            return Ok(());
        };
        let Some(AdmittedWindowFrame {
            surface,
            mut input,
            clock,
        }) = admitted
        else {
            if let Some(clear_color) = window.gpu.as_ref().map(|graphics| graphics.clear_color)
                && present_clear(window, gpu, frame, clear_color, scopes)?
            {
                window.clear_compositor_layers(id, &mut self.app);
            }
            return Ok(());
        };
        let (ui, _) = host
            .surfaces
            .get_mut(&surface)
            .ok_or(HostError::MissingSurface(surface))?;
        let screen = input.render_surface();
        let mut encoder = gpu
            .device
            .create_command_encoder(&debug_labels::encoder_descriptor(
                debug_labels::ENCODER_HOST_FRAME,
            ));
        let mut frame_encoder =
            EncoderDebugGroup::new(&mut encoder, debug_labels::GROUP_HOST_FRAME);
        let revision = ui.store.value_revision();
        let FrameRequests { redraw, siblings } =
            self.app
                .before_frame(surface, ui, gpu, &mut frame_encoder, input, &mut host.text);
        if gpu.errors.is_lost() {
            return Ok(());
        }
        #[cfg(feature = "vello")]
        let mut prepass = host
            .rendering
            .vectors
            .get_or_insert_with(|| fret_wgpu::VelloLayerRenderer::new(&gpu.device, &gpu.queue))
            .begin_prepass();
        #[cfg(feature = "vello")]
        {
            let vector = VectorFrame::new(&mut prepass, &mut frame_encoder, screen);
            let vector = match scopes.as_mut() {
                Some(scopes) => vector.with_validation(&gpu.device, &mut scopes.validation),
                None => vector,
            };
            self.app.vector_frame(surface, ui, vector)?;
        }
        drop(frame_encoder);
        ui.request_publication_after(revision);
        if !window.popup_frame_is_current(ui) {
            return Ok(());
        }
        #[cfg(feature = "devtools")]
        let upload_start = ui.inspector.measure();
        sync_gpu_uploads(
            gpu,
            &host.rendering.uploads,
            profile_sink(&mut host.profiler),
        )?;
        #[cfg(feature = "devtools")]
        let upload = upload_start.map_or(Duration::ZERO, |start| start.elapsed());
        let result = step_window_frame(
            window,
            surface,
            ui,
            &mut self.app,
            &mut host.text,
            (&mut input, clock),
            profile_sink(&mut host.profiler),
        )?;
        if !window.popup_layout_is_current(ui) {
            return Ok(());
        }
        let graphics = window
            .gpu
            .as_mut()
            .ok_or(HostError::WindowUnavailable(id))?;
        let target = PassTargetKey::new(graphics.config.format);
        #[cfg(feature = "devtools")]
        let inspector_trace = ui.inspector_wants_batch_trace();
        #[cfg(not(feature = "devtools"))]
        let inspector_trace = false;
        let app_trace = self.app.wants_batch_trace(surface);
        window.batch_candidate.clear();
        let mut continuous =
            host.driver
                .continues(surface, false, self.app.sim_clock_active(surface));
        window.compositor_frame.placements.clear();
        let paper_white = graphics.paper_white;
        let Some(submitted) = (WindowEncoder {
            encoder,
            scopes,
            device: &gpu.device,
            queue: &gpu.queue,
            errors: &gpu.errors,
            submissions: &mut gpu.submissions,
            staging: &mut gpu.staging,
        })
        .record_and_submit(
            &mut gpu.renderer,
            #[cfg(feature = "vello")]
            prepass,
            WindowDraw {
                profiler: profile_sink(&mut host.profiler),
                pass: &mut graphics.pass,
                texture: &frame.texture,
                clear_color: graphics.clear_color,
                list: &ui.list,
                screen,
                fonts: &host.text,
            },
            |staged| {
                if app_trace {
                    window.batch_candidate.extend(staged.batch_trace());
                } else if inspector_trace {
                    window
                        .batch_candidate
                        .extend(staged.batch_trace().take(512));
                }
            },
            host.rendering.slots.same_pass_callback(
                |id| Some((surface, id)),
                target,
                paper_white,
                (&gpu.device, &gpu.queue),
                &mut window.compositor_frame.placements,
                |surface| continuous |= host.driver.continues(surface, true, false),
            ),
        )?
        else {
            return Ok(());
        };
        #[cfg(not(feature = "devtools"))]
        let _ = submitted;
        let stats = recorded_frame(
            &graphics.pass,
            &mut window.surface_schedule,
            &mut continuous,
        );
        if gpu.errors.is_lost() {
            return Ok(());
        }
        window.window.pre_present_notify();
        gpu.queue.present(frame);
        window.texture_revision = host.rendering.uploads.revision();
        let presented_at = Instant::now();
        host.driver.note_presented(presented_at, id, surface);
        ui.frame_stats = stats;
        if app_trace {
            self.app
                .batch_trace(surface, &mut window.batch_candidate.iter().cloned());
        }
        #[cfg(feature = "devtools")]
        {
            fret_devtools::DevTools::publish_renderer_stats(
                &ui.tree,
                ui.root,
                Some(renderer_stats_snapshot(stats)),
            );
            if inspector_trace {
                ui.inspector
                    .publish_batches(&mut ui.tree, ui.root, &window.batch_candidate);
            }
            ui.inspector.record_presented(
                upload + submitted.upload,
                presented_at.saturating_duration_since(latency.started),
                latency.budget,
                submitted.prepare,
            );
        }
        if redraw_after_frame(ui, redraw, result) || continuous {
            window.request_redraw();
        }
        self.finish_window_frame(
            event_loop,
            id,
            surface,
            siblings,
            PresentedFrame::Wgpu(stats),
        );
        Ok(())
    }

    #[cfg(feature = "backend-cpu")]
    fn redraw_cpu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        admitted: Option<AdmittedWindowFrame>,
        commands: &mut Vec<HostCommand>,
        #[cfg(feature = "devtools")] latency: FrameLatency,
    ) -> Result<(), HostError> {
        if id == HostWindowId::PRIMARY && self.session.dock.is_some() {
            return self.redraw_dock_cpu(
                event_loop,
                commands,
                #[cfg(feature = "devtools")]
                latency,
            );
        }
        let host = &mut self.session;
        let (Some(window), Some(cpu)) = (
            live_window(&mut host.windows, id),
            host.rendering.cpu.as_mut(),
        ) else {
            return Ok(());
        };
        window.sim_frame_at = None;
        let size = window.coordinates.pixels;
        let clear_color = window.options.clear_color;
        let Some(AdmittedWindowFrame {
            surface,
            mut input,
            clock,
        }) = admitted
        else {
            let frame = PresentFrame {
                list: &DrawList::new(),
                size,
                scale_factor: window.coordinates.scale() as f32,
                damage: DamageRegion::EMPTY,
                fonts: &host.text,
            };
            window
                .cpu
                .as_mut()
                .ok_or(HostError::WindowUnavailable(id))?
                .present(cpu, None, clear_color, frame, || true)?;
            window.reveal();
            return Ok(());
        };
        let (ui, _) = host
            .surfaces
            .get_mut(&surface)
            .ok_or(HostError::MissingSurface(surface))?;
        #[cfg(feature = "devtools")]
        ui.inspector.clear_batches(&mut ui.tree, ui.root);
        let revision = ui.store.value_revision();
        let FrameRequests { redraw, siblings } =
            self.app
                .before_cpu_frame(surface, ui, cpu, input, &mut host.text);
        ui.request_publication_after(revision);
        if !window.popup_frame_is_current(ui) {
            return Ok(());
        }
        ui.paint_cache.enable_damage_tracking();
        let result = step_window_frame(
            window,
            surface,
            ui,
            &mut self.app,
            &mut host.text,
            (&mut input, clock),
            profile_sink(&mut host.profiler),
        )?;
        if !window.popup_layout_is_current(ui) {
            return Ok(());
        }
        #[cfg(feature = "devtools")]
        let upload_start = ui.inspector.measure();
        cpu.sync_uploads(&host.rendering.uploads)?;
        #[cfg(feature = "devtools")]
        let upload = upload_start.map_or(Duration::ZERO, |start| start.elapsed());
        let frame = PresentFrame {
            list: &ui.list,
            size,
            scale_factor: input.scale_factor(),
            damage: cpu_frame_damage(ui, result, input.force_extract || window.pending.is_some()),
            fonts: &host.text,
        };
        let stats = match window
            .cpu
            .as_mut()
            .ok_or(HostError::WindowUnavailable(id))?
            .present(
                cpu,
                Some(ui.paint_identity(surface)),
                clear_color,
                frame,
                || true,
            ) {
            Ok(stats) => stats,
            Err(error) => return self.recover_popup_presentation(event_loop, id, error.into()),
        };
        if stats.is_some() {
            window.texture_revision = host.rendering.uploads.revision();
            let presented_at = Instant::now();
            host.driver.note_presented(presented_at, id, surface);
            #[cfg(feature = "devtools")]
            {
                fret_devtools::DevTools::publish_renderer_stats(&ui.tree, ui.root, None);
                ui.inspector.record_presented(
                    upload,
                    presented_at.saturating_duration_since(latency.started),
                    latency.budget,
                    None,
                );
            }
        } else {
            #[cfg(feature = "devtools")]
            ui.inspector.complete_frame(Some(upload));
        }
        schedule_cpu_sim(
            window,
            host.driver
                .continues(surface, false, self.app.sim_clock_active(surface)),
        );
        if redraw_after_frame(ui, redraw, result) {
            window.request_redraw();
        }
        self.finish_window_frame(
            event_loop,
            id,
            surface,
            siblings,
            PresentedFrame::Cpu(stats),
        );
        Ok(())
    }

    #[cfg(feature = "backend-cpu")]
    fn redraw_dock_cpu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        commands: &mut Vec<HostCommand>,
        #[cfg(feature = "devtools")] latency: FrameLatency,
    ) -> Result<(), HostError> {
        self.redraw_dock(event_loop, |host, app, display, siblings| {
            let window = host
                .windows
                .get_mut(&HostWindowId::PRIMARY)
                .ok_or(HostError::WindowUnavailable(HostWindowId::PRIMARY))?;
            let dock = host.dock.as_mut().ok_or(HostError::Dock)?;
            let cpu = host
                .rendering
                .cpu
                .as_mut()
                .ok_or(HostError::BackendUnavailable)?;
            window.sim_frame_at = None;
            let mut continuous = false;
            let composed = compose_dock(
                dock,
                display,
                window,
                (&mut host.surfaces, app),
                (
                    &mut host.text,
                    &mut RedrawActions {
                        profiler: &mut host.profiler,
                        services: (
                            &mut host.clipboard,
                            &mut host.on_action,
                            &mut host.rendering.uploads,
                        )
                            .into(),
                        commands,
                    },
                    siblings,
                ),
                |app, surface, ui, input, text| {
                    continuous |=
                        host.driver
                            .continues(surface, false, app.sim_clock_active(surface));
                    Ok(app.before_cpu_frame(surface, ui, cpu, input, text))
                },
            )?;
            #[cfg(feature = "devtools")]
            let upload_start = Instant::now();
            cpu.sync_uploads(&host.rendering.uploads)?;
            #[cfg(feature = "devtools")]
            let upload = upload_start.elapsed();
            let mut damage = dock.cpu_damage.finish(window.coordinates.mapping());
            if host
                .rendering
                .uploads
                .has_updates_for(&dock.list, window.texture_revision)
                || !damage.is_empty()
                    && dock
                        .list
                        .commands()
                        .iter()
                        .any(|cmd| matches!(cmd, fret_render::DrawCmd::BackdropBlur { .. }))
            {
                damage = DamageRegion::FULL;
            }
            let frame = PresentFrame {
                list: &dock.list,
                size: window.coordinates.pixels,
                scale_factor: window.coordinates.scale() as f32,
                damage,
                fonts: &host.text,
            };
            let stats = window
                .cpu
                .as_mut()
                .ok_or(HostError::WindowUnavailable(HostWindowId::PRIMARY))?
                .present(cpu, None, window.options.clear_color, frame, || true)?;
            dock.cpu_damage.commit();
            schedule_cpu_sim(window, continuous);
            if stats.is_some() {
                window.texture_revision = host.rendering.uploads.revision();
                let presented_at = Instant::now();
                host.driver.note_presented(
                    presented_at,
                    HostWindowId::PRIMARY,
                    window.active.unwrap_or(SurfaceId::ROOT),
                );
                #[cfg(feature = "devtools")]
                for pane in display.all_panes() {
                    if let Some((ui, _)) =
                        host.surfaces.get_mut(&display.surface_id(dock, pane.item))
                    {
                        fret_devtools::DevTools::publish_renderer_stats(&ui.tree, ui.root, None);
                        ui.inspector.record_presented(
                            upload,
                            presented_at.saturating_duration_since(latency.started),
                            latency.budget,
                            None,
                        );
                    }
                }
            }
            Ok(Some((PresentedFrame::Cpu(stats), composed)))
        })
    }

    #[cfg(feature = "backend-wgpu")]
    fn redraw_dock_wgpu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        frame: wgpu::SurfaceTexture,
        scopes: &mut Option<GpuErrorScopes>,
        commands: &mut Vec<HostCommand>,
        #[cfg(feature = "devtools")] latency: FrameLatency,
    ) -> Result<(), HostError> {
        self.redraw_dock(event_loop, |host, app, display, siblings| {
            let window = host
                .windows
                .get_mut(&HostWindowId::PRIMARY)
                .ok_or(HostError::WindowUnavailable(HostWindowId::PRIMARY))?;
            let dock = host.dock.as_mut().ok_or(HostError::Dock)?;
            let gpu = host
                .rendering
                .gpu
                .as_mut()
                .ok_or(HostError::BackendUnavailable)?;
            let screen = window.coordinates.surface();
            let mut encoder = gpu
                .device
                .create_command_encoder(&debug_labels::encoder_descriptor(
                    debug_labels::ENCODER_HOST_FRAME,
                ));
            let mut frame_encoder =
                EncoderDebugGroup::new(&mut encoder, debug_labels::GROUP_HOST_FRAME);
            #[cfg(feature = "vello")]
            let mut prepass = host
                .rendering
                .vectors
                .get_or_insert_with(|| fret_wgpu::VelloLayerRenderer::new(&gpu.device, &gpu.queue))
                .begin_prepass();
            let mut continuous = false;
            let composed = compose_dock(
                dock,
                display,
                window,
                (&mut host.surfaces, app),
                (
                    &mut host.text,
                    &mut RedrawActions {
                        profiler: &mut host.profiler,
                        services: (
                            &mut host.clipboard,
                            &mut host.on_action,
                            &mut host.rendering.uploads,
                        )
                            .into(),
                        commands,
                    },
                    siblings,
                ),
                |app, surface, ui, input, text| {
                    continuous |=
                        host.driver
                            .continues(surface, false, app.sim_clock_active(surface));
                    let requests =
                        app.before_frame(surface, ui, gpu, &mut frame_encoder, input, text);
                    #[cfg(feature = "vello")]
                    {
                        let vector = VectorFrame::new(
                            &mut prepass,
                            &mut frame_encoder,
                            input.render_surface(),
                        );
                        let vector = match scopes.as_mut() {
                            Some(scopes) => {
                                vector.with_validation(&gpu.device, &mut scopes.validation)
                            }
                            None => vector,
                        };
                        app.vector_frame(surface, ui, vector)?;
                    }
                    Ok(requests)
                },
            )?;
            drop(frame_encoder);
            if gpu.errors.is_lost() {
                return Ok(None);
            }
            #[cfg(feature = "devtools")]
            let upload_start = Instant::now();
            sync_gpu_uploads(
                gpu,
                &host.rendering.uploads,
                profile_sink(&mut host.profiler),
            )?;
            #[cfg(feature = "devtools")]
            let upload = upload_start.elapsed();
            let graphics = window
                .gpu
                .as_mut()
                .ok_or(HostError::WindowUnavailable(HostWindowId::PRIMARY))?;
            let target = PassTargetKey::new(graphics.config.format);
            window.compositor_frame.placements.clear();
            let paper_white = graphics.paper_white;
            let Some(submitted) = (WindowEncoder {
                encoder,
                scopes,
                device: &gpu.device,
                queue: &gpu.queue,
                errors: &gpu.errors,
                submissions: &mut gpu.submissions,
                staging: &mut gpu.staging,
            })
            .record_and_submit(
                &mut gpu.renderer,
                #[cfg(feature = "vello")]
                prepass,
                WindowDraw {
                    profiler: profile_sink(&mut host.profiler),
                    pass: &mut graphics.pass,
                    texture: &frame.texture,
                    clear_color: graphics.clear_color,
                    list: &dock.list,
                    screen,
                    fonts: &host.text,
                },
                |_| {},
                host.rendering.slots.same_pass_callback(
                    |id| dock.slot_placements.get(id as usize).copied(),
                    target,
                    paper_white,
                    (&gpu.device, &gpu.queue),
                    &mut window.compositor_frame.placements,
                    |surface| continuous |= host.driver.continues(surface, true, false),
                ),
            )?
            else {
                return Ok(None);
            };
            #[cfg(not(feature = "devtools"))]
            let _ = submitted;
            let stats = recorded_frame(
                &graphics.pass,
                &mut window.surface_schedule,
                &mut continuous,
            );
            if gpu.errors.is_lost() {
                return Ok(None);
            }
            window.window.pre_present_notify();
            gpu.queue.present(frame);
            window.texture_revision = host.rendering.uploads.revision();
            let presented_at = Instant::now();
            host.driver.note_presented(
                presented_at,
                HostWindowId::PRIMARY,
                window.active.unwrap_or(SurfaceId::ROOT),
            );
            #[cfg(feature = "devtools")]
            {
                let renderer_stats = Some(renderer_stats_snapshot(stats));
                for pane in display.all_panes() {
                    if let Some((ui, _)) =
                        host.surfaces.get_mut(&display.surface_id(dock, pane.item))
                    {
                        fret_devtools::DevTools::publish_renderer_stats(
                            &ui.tree,
                            ui.root,
                            renderer_stats,
                        );
                        ui.inspector.record_presented(
                            upload + submitted.upload,
                            presented_at.saturating_duration_since(latency.started),
                            latency.budget,
                            submitted.prepare,
                        );
                    }
                }
            }
            if continuous {
                window.request_redraw();
            }
            Ok(Some((PresentedFrame::Wgpu(stats), composed)))
        })
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    fn redraw_dock(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        render: impl FnOnce(
            &mut super::super::HostSession,
            &mut A,
            &SolvedWindow,
            &mut Vec<SurfaceId>,
        ) -> Result<Option<(PresentedFrame, ComposedDock)>, HostError>,
    ) -> Result<(), HostError> {
        let id = HostWindowId::PRIMARY;
        let previous_document = self.session.active_document_context();
        let previous_overlay = self.session.dock.as_ref().and_then(|dock| {
            let frame = dock.presented.as_ref()?;
            Some((frame.surface.overlay_surface()?, frame.surface.overlay?))
        });
        let previous_overlay_claimed = self.stationary_primary_mouse_hits_overlay();
        let host = &mut self.session;
        let Some(window) = live_window(&mut host.windows, id) else {
            return Ok(());
        };
        let mapping = window.coordinates.mapping();
        let dock = host.dock.as_mut().ok_or(HostError::Dock)?;
        dock.titles.active_item = window.active.and_then(|id| dock.bound_item(id));
        self.app.dock_environment(&window.environment);
        let palette = dock.chrome_theme(&self.app, &window.environment);
        let solved = dock.prepare_with_theme(
            &self.app,
            &mut host.text,
            mapping.logical_size(),
            mapping.scale(),
            palette,
        )?;
        let mut siblings = Vec::new();
        let result = render(host, &mut self.app, &solved, &mut siblings);
        #[cfg(feature = "devtools")]
        if let Some(dock) = &host.dock {
            for pane in solved.all_panes() {
                if let Some((ui, _)) = host.surfaces.get_mut(&solved.surface_id(dock, pane.item)) {
                    ui.inspector.abandon_frame();
                }
            }
        }
        let (stats, composed) = match result {
            Ok(Some(presented)) => presented,
            Ok(None) => {
                retain_undelivered_siblings(&mut self.session.surfaces, siblings);
                return Ok(());
            }
            Err(err) => {
                retain_undelivered_siblings(&mut self.session.surfaces, siblings);
                return Err(err);
            }
        };
        let dock = self.session.dock.as_mut().ok_or(HostError::Dock)?;
        // All fallible admission is complete before retiring old input routes.
        // Dispatch terminal events while the old keyed bindings still resolve.
        let retired = match dock.admit_presentation(&solved) {
            Ok(retired) => retired,
            Err(err) => {
                composed.abort(&mut dock.staged_panes);
                retain_undelivered_siblings(&mut self.session.surfaces, siblings);
                return Err(err);
            }
        };
        for surface in retired.into_iter().flatten() {
            self.cancel_pane_captures(event_loop, surface);
            self.settle_surface_drag(event_loop, surface);
            if let Some((ui, _)) = self.session.surfaces.get_mut(&surface) {
                ui.tree.invalidate_drop_destinations();
            }
        }
        let dock = self.session.dock.as_mut().ok_or(HostError::Dock)?;
        let next_overlay = solved.overlay_surface().zip(solved.overlay);
        dock.commit_presentation(solved, mapping);
        composed.commit(&mut self.session.surfaces, &mut dock.staged_panes);
        let closing: Vec<_> = dock.closing.iter().copied().collect();
        #[cfg(feature = "backend-cpu")]
        self.session.capture_mismatched_layouts.clear();
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return Ok(());
        };
        window.dock_mapping = Some(mapping);
        self.session.report_overlay_hits(&mut self.app);
        self.validate_presented_splitter();
        self.commit_dock_focus(event_loop)?;
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return Ok(());
        };
        window.reveal();
        if let Some(presentation) = self
            .session
            .dock
            .as_ref()
            .and_then(|dock| dock.presented.as_ref())
        {
            self.app.dock_presented(id, &presentation.surface);
        }
        for surface in closing {
            self.cancel_pane_captures(event_loop, surface);
            if self.session.exiting || live_window(&mut self.session.windows, id).is_none() {
                return Ok(());
            }
            if self.session.window_for_surface(surface).is_none()
                && let Some(dock) = &mut self.session.dock
                && dock.closing.contains(&surface)
            {
                if let Some(item) = dock.bound_item(surface) {
                    dock.titles
                        .remove(&mut self.session.text, dockspace::TabKey::Item(item));
                }
                self.destroy_surface(event_loop, surface);
                if !self.session.surfaces.contains_key(&surface)
                    && let Some(dock) = &mut self.session.dock
                {
                    dock.closing.remove(&surface);
                }
                if self.session.exiting || live_window(&mut self.session.windows, id).is_none() {
                    return Ok(());
                }
            }
        }
        self.publish_document_change(previous_document);
        self.publish_dock_accessibility(Instant::now());
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return Ok(());
        };
        if let Some(surface) = window.active {
            self.finish_window_frame(event_loop, id, surface, siblings, stats);
        } else {
            #[cfg(feature = "backend-wgpu")]
            window.clear_compositor_layers(id, &mut self.app);
        }
        let next_overlay_claimed = self.stationary_primary_mouse_hits_overlay();
        if previous_overlay != next_overlay
            || previous_overlay_claimed != next_overlay_claimed
            || std::mem::take(&mut self.overlay_hover_dirty)
        {
            self.rehit_stationary_primary_mouse(event_loop);
        }
        Ok(())
    }

    fn stationary_primary_mouse_points(&self) -> Vec<(fret_core::input::InputDeviceId, [f32; 2])> {
        let id = HostWindowId::PRIMARY;
        let Some(window) = self.session.windows.get(&id).filter(|window| {
            !window.retiring
                && !window.occluded
                && !window.cursor_outside
                && !self.session.pointer_lock.held_in(id)
        }) else {
            return Vec::new();
        };
        let Some(fallback_cursor) = window.cursor else {
            return Vec::new();
        };
        if !self.session.drag.is_empty() {
            return Vec::new();
        }
        let Some(dock) = self.session.dock.as_ref() else {
            return Vec::new();
        };
        if dock.has_active_manipulation() || !dock.captures.is_empty() {
            return Vec::new();
        }
        let mut devices: Vec<_> = dock
            .hovered
            .keys()
            .filter_map(|&(device, pointer)| {
                (pointer == fret_core::PointerId::Mouse).then_some(device)
            })
            .collect();
        if devices.is_empty() {
            devices.push(fret_core::input::InputDeviceId::DEFAULT);
        }
        let mapping = window.input_mapping();
        let open_surfaces = dock.open_surfaces();
        devices
            .into_iter()
            .filter_map(|device| {
                let captured_in_surface = open_surfaces.iter().any(|surface| {
                    self.session.surfaces.get(surface).is_some_and(|(ui, _)| {
                        ui.tree
                            .pointer_capture_for_device(device, fret_core::PointerId::Mouse)
                            .is_some()
                    })
                });
                if captured_in_surface {
                    return None;
                }
                let observed = self.session.drag.native.cursor(id, device);
                let cursor = if !observed.outside {
                    observed.position.unwrap_or(fallback_cursor)
                } else {
                    return None;
                };
                let point = mapping.logical_point([cursor.x as f32, cursor.y as f32]);
                mapping
                    .contains_logical_point(point)
                    .then_some((device, point))
            })
            .collect()
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    fn stationary_primary_mouse_hits_overlay(&self) -> bool {
        let Some(dock) = self.session.dock.as_ref() else {
            return false;
        };
        let modal_pane = self.session.dock_modal_pane();
        let overlay_allowed = |overlay| modal_pane.is_none_or(|pane| pane == overlay);
        self.stationary_primary_mouse_points()
            .into_iter()
            .any(|(device, point)| {
                dock.overlay_hit_allowed(
                    &self.session.surfaces,
                    (device, fret_core::PointerId::Mouse),
                    point,
                    overlay_allowed,
                )
                .is_some()
            })
    }

    pub(super) fn rehit_stationary_primary_mouse(&mut self, event_loop: &dyn ActiveEventLoop) {
        for (device, point) in self.stationary_primary_mouse_points() {
            self.rehit_released_mouse(event_loop, HostWindowId::PRIMARY, device, point);
        }
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    fn commit_dock_focus(&mut self, event_loop: &dyn ActiveEventLoop) -> Result<(), HostError> {
        let id = HostWindowId::PRIMARY;
        let modal_pane = self.session.dock_modal_pane();
        let has_active_overlay_menu = self.session.has_active_overlay_menu(id);
        let host = &mut self.session;
        let Some(window) = live_window(&mut host.windows, id) else {
            return Ok(());
        };
        let dock = host.dock.as_mut().ok_or(HostError::Dock)?;
        let previous = window.active;
        let requested_pane = dock.presented_focus_request();
        dock.pending_focus = None;
        let overlay = dock
            .presented
            .as_ref()
            .and_then(|frame| frame.surface.overlay_surface());
        let available = |surface| dock.placement(surface).is_some();
        let first_pane = |exclude: Option<SurfaceId>| {
            dock.presented
                .as_ref()?
                .surface
                .all_panes()
                .map(|pane| dock.surface(pane.item))
                .find(|&surface| Some(surface) != exclude && available(surface))
        };
        let active = resolve_dock_focus_target(
            modal_pane,
            requested_pane,
            previous,
            overlay,
            has_active_overlay_menu,
            &mut host.overlay_modal_return_surface,
            available,
            first_pane,
        );
        self.change_dock_focus(event_loop, active);
        Ok(())
    }

    pub(super) fn settle_overlay_modal_focus(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.session.overlay_modal_return_surface.is_none() {
            return;
        }
        let id = HostWindowId::PRIMARY;
        let Some(overlay) = self.session.overlay_surface() else {
            self.session.overlay_modal_return_surface = None;
            return;
        };
        if self.session.dock_modal_pane() == Some(overlay)
            || self.session.has_active_overlay_menu(id)
        {
            return;
        }
        let active = self
            .session
            .windows
            .get(&id)
            .and_then(|window| window.active);
        if active != Some(overlay) {
            self.session.overlay_modal_return_surface = None;
            return;
        }
        if self
            .session
            .dock
            .as_ref()
            .is_some_and(|dock| dock.pending_focus.is_some())
        {
            return;
        }
        let Some(return_surface) = self.session.overlay_modal_return_surface.take() else {
            return;
        };
        let target = self.session.dock.as_ref().and_then(|dock| {
            let available = |surface| dock.placement(surface).is_some();
            Some(return_surface)
                .filter(|&surface| surface != overlay && available(surface))
                .or_else(|| {
                    dock.presented
                        .as_ref()?
                        .surface
                        .all_panes()
                        .map(|pane| dock.surface(pane.item))
                        .find(|&surface| surface != overlay && available(surface))
                })
        });
        if let Some(target) = target {
            self.focus_dock_surface(event_loop, target);
        }
    }

    pub(super) fn change_dock_focus(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        target: Option<SurfaceId>,
    ) {
        let id = HostWindowId::PRIMARY;
        let overlay = self.session.overlay_surface();
        let overlay_modal = overlay.is_some() && self.session.dock_modal_pane() == overlay;
        let host = &mut self.session;
        let placement = target.and_then(|surface| host.dock.as_ref()?.placement(surface));
        let Some(window) = live_window(&mut host.windows, id) else {
            return;
        };
        if window.active == target {
            if placement.is_some() || target.is_none() {
                window.pane_placement = placement;
            }
            return;
        }
        let previous = window.show(
            target,
            &mut host.surfaces,
            (&mut host.pointer_lock, id),
            Instant::now(),
        );
        window.pane_placement = placement;
        update_overlay_modal_return_surface(
            &mut host.overlay_modal_return_surface,
            overlay,
            overlay_modal,
            previous,
            target,
        );
        if let Some(previous) = previous {
            if let Some(target) = target {
                window.trackpad.pane_switched(previous, target);
            }
            self.blur_dock_pane(event_loop, previous);
            self.settle_surface_drag(event_loop, previous);
        }
        if let Some(surface) = target {
            self.record_document_activation(id, surface);
            self.sync_window_input(event_loop, id);
        }
    }

    fn publish_dock_accessibility(&mut self, now: Instant) {
        let host = &mut self.session;
        let Some(dock) = &mut host.dock else {
            return;
        };
        dock.a11y.next_scroll_update = None;
        let Some(window) = live_window(&mut host.windows, HostWindowId::PRIMARY) else {
            return;
        };
        if !dock.a11y.active {
            return;
        }
        let Some(frame) = dock.presented.as_ref() else {
            return;
        };
        let panes: Vec<_> = frame
            .surface
            .all_panes()
            .filter(|pane| dock.is_primary_item(pane.item))
            .map(|&pane| (dock.surface(pane.item), pane))
            .collect();
        dock.a11y.publish_with_chrome(
            (
                &panes,
                Some(super::super::docking::DockA11yChrome {
                    surface: &frame.surface,
                    dock: &dock.dock,
                    bindings: &dock.bindings,
                }),
                |surface| !self.semantic_flushes.contains_key(&surface),
            ),
            window.active.filter(|_| window.has_focus()),
            frame.mapping,
            (&mut host.surfaces, &mut host.text, &mut self.app),
            now,
            |update| window.accesskit.update_if_active(|| update),
        );
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    fn finish_window_frame(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        surface: SurfaceId,
        siblings: Vec<SurfaceId>,
        presentation: PresentedFrame,
    ) {
        #[cfg(feature = "backend-cpu")]
        if matches!(presentation, PresentedFrame::Cpu(None))
            && self
                .session
                .windows
                .get(&id)
                .is_some_and(|window| window.pending == Some(surface))
        {
            // A staged window needs a presented frame before taking ownership of a pane.
            return;
        }
        if let Some(window) = live_window(&mut self.session.windows, id)
            && let Some((ui, _)) = self.session.surfaces.get(&surface)
        {
            window.publish_popup_geometry(ui);
        }
        if !finish_presentation(
            self,
            |driver| driver.settle_frame(event_loop, id, surface),
            |driver| {
                let (_, active, ui, _) = driver.session.active_mut(id)?;
                (active == surface)
                    .then(|| ui.tree.take_pointer_lock_request())
                    .flatten()
            },
            |driver, response| {
                let host = &mut driver.session;
                let applied = if let Some(window) = live_window(&mut host.windows, id)
                    && let Some((_, ui)) = window.active_surface(&mut host.surfaces)
                {
                    let press = host.pointer_lock.scrub_press(id);
                    apply_input_lock(
                        &ui.tree,
                        response.pointer_lock,
                        press,
                        |lock, hide, fallback| {
                            host.pointer_lock
                                .widget(id, window, press, lock, hide, fallback)
                        },
                    )
                } else {
                    true
                };
                if super::input::failed_lock_acquisition(response.pointer_lock, applied) {
                    driver.dispatch(
                        event_loop,
                        id,
                        MOUSE_CANCEL.with_origin(fret_core::InputOrigin::Programmatic),
                    );
                }
            },
        ) {
            return;
        }
        #[cfg(feature = "backend-wgpu")]
        if matches!(presentation, PresentedFrame::Wgpu(_))
            && let Some(window) = live_window(&mut self.session.windows, id)
        {
            window.publish_compositor_layers(id, &mut self.app);
        }
        if !self.semantic_flushes.contains_key(&surface)
            && (id != HostWindowId::PRIMARY || self.session.dock.is_none())
            && let Some(window) = live_window(&mut self.session.windows, id)
        {
            let ui = window.active_surface(&mut self.session.surfaces);
            window.publish_accessibility(ui, &mut self.app, &mut self.session.text, Instant::now());
        }
        self.sync_popups(event_loop, id);
        let mut commands = match presentation {
            #[cfg(feature = "backend-wgpu")]
            PresentedFrame::Wgpu(stats) => self.app.presented(surface, id, stats),
            #[cfg(feature = "backend-cpu")]
            PresentedFrame::Cpu(Some(stats)) => self.app.cpu_presented(surface, id, stats),
            #[cfg(feature = "backend-cpu")]
            PresentedFrame::Cpu(None) => Vec::new(),
        };
        for sibling in siblings {
            // A dock request can target the window's active pane from another pane.
            if sibling == surface && (id != HostWindowId::PRIMARY || self.session.dock.is_none()) {
                continue;
            }
            if let Some((ui, _)) = self.session.surfaces.get_mut(&sibling) {
                ui.pane.sibling();
            }
            commands.push(HostCommand::Redraw(sibling));
        }
        self.commands(event_loop, commands);
    }

    pub(super) fn finish_retirement(&mut self, id: HostWindowId) {
        if !self
            .session
            .windows
            .get(&id)
            .is_some_and(|window| window.retiring)
        {
            return;
        }
        self.session.revoke_window_close(id);
        self.session
            .documents
            .retain(|document| document.window != id);
        if let Some(window) = self
            .session
            .windows
            .remove_entry(&id)
            .map(|(_, window)| window)
        {
            self.session.native.remove(&window.window.id());
            #[cfg(feature = "backend-wgpu")]
            let window = {
                let mut window = window;
                window.clear_compositor_layers(id, &mut self.app);
                window
            };
            drop(window);
            self.session.pointer_lock.forget_destroyed_window(id);
            if let Some(dock) = &mut self.session.dock {
                dock.native.windows.remove(&id);
            }
            #[cfg(feature = "backend-wgpu")]
            if let Some(gpu) = self
                .session
                .rendering
                .gpu
                .as_mut()
                .filter(|gpu| !gpu.errors.is_lost())
            {
                gpu.renderer.reclaim_unused_glyph_pages();
            }
        }
    }

    #[cfg(feature = "backend-wgpu")]
    pub(super) fn gpu_error(&mut self, error: &str) {
        for (&id, window) in &self.session.windows {
            if !window.retiring {
                self.app.on_error(id, error);
            }
        }
    }

    #[cfg(feature = "backend-wgpu")]
    pub(in crate::session) fn recover_gpu(&mut self, now: Instant) -> Result<(), HostError> {
        if self.session.rendering.gpu_suspended {
            return Ok(());
        }
        if self.gpu_recovery.deadline().is_none()
            && let Some(device) = self.session.rendering.recoverable_gpu().cloned()
        {
            for (&id, window) in &mut self.session.windows {
                window.clear_compositor_layers(id, &mut self.app);
            }
            let retirements: Vec<_> = self
                .session
                .windows
                .iter()
                .filter_map(|(&id, window)| window.retiring.then_some(id))
                .collect();
            for ticket in retirements {
                self.finish_retirement(ticket);
            }
            if self.session.exiting {
                return Ok(());
            }
            self.app.purge_gpu_resources();
            let reason = device.latest();
            let reason = reason.as_deref().unwrap_or("device lost");
            self.gpu_recovery.begin(device, now, reason)?;
        }
        if self.session.exiting {
            return Ok(());
        }
        let Some(device) = self.gpu_recovery.take_due(now) else {
            return Ok(());
        };
        match self.session.recover_gpu(&mut self.app, &device) {
            Ok(()) => self.gpu_recovery.recovered(Instant::now()),
            Err(error) => {
                let reason = error.to_string();
                let device = self
                    .session
                    .rendering
                    .recovery_observer
                    .take()
                    .filter(|candidate| candidate.is_lost())
                    .unwrap_or(device);
                if device.is_destroyed() {
                    self.session.rendering.recovery_observer = Some(device);
                } else {
                    self.gpu_recovery
                        .schedule(device, Instant::now(), &reason)?;
                }
            }
        }
        Ok(())
    }

    fn flush_pending_semantics(&mut self, event_loop: &dyn ActiveEventLoop, now: Instant) -> bool {
        let mut dock_changed = false;
        for (surface, retry) in std::mem::take(&mut self.semantic_flushes) {
            let Some(id) = self.session.window_for_surface(surface) else {
                continue;
            };
            if retry.is_some_and(|due| now < due) {
                self.semantic_flushes.entry(surface).or_insert(retry);
                continue;
            }
            let Some((ui, _)) = self.session.surfaces.get_mut(&surface) else {
                continue;
            };
            let redraw = if ui.store.has_pending_publication(&ui.tree) {
                let response = self.actions_for_surface(
                    event_loop,
                    id,
                    surface,
                    None,
                    InputResponse::default(),
                );
                (!response.suppressed).then(|| {
                    self.session
                        .surfaces
                        .get(&surface)
                        .is_some_and(|(ui, _)| ui.tree.has_dirty_visuals())
                })
            } else {
                match flush_surface_semantics(surface, ui, &mut self.app, &mut self.session.text) {
                    Ok(redraw) => Some(redraw),
                    Err(error) => {
                        self.app.on_error(id, &error.to_string());
                        None
                    }
                }
            };
            let host = &mut self.session;
            if host.window_for_surface(surface) != Some(id) {
                continue;
            }
            let Some(redraw) = redraw else {
                self.semantic_flushes
                    .entry(surface)
                    .or_insert(Some(now + PLATFORM_RETRY_DELAY));
                continue;
            };
            if let Some(window) = live_window(&mut host.windows, id) {
                let visible = if let Some(dock) =
                    host.dock.as_ref().filter(|_| id == HostWindowId::PRIMARY)
                {
                    let presented = dock.placement(surface).is_some();
                    dock_changed |= presented;
                    presented
                } else {
                    window.active == Some(surface)
                };
                if visible && redraw {
                    window.request_redraw();
                }
            }
        }
        dock_changed
    }

    pub(super) fn wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        #[cfg(target_os = "windows")]
        let ime_busy = fret_platform_windows::defer_ime_locks();
        self.resolve_exit(event_loop);
        self.flush_mouse_motion(event_loop);
        self.flush_dock_desktop_motion(event_loop);
        let now = Instant::now();
        let raw_release_wait = self.flush_native_releases(event_loop, now);
        self.retire_blocked_scrolls(event_loop, now);
        self.expire_dock_scroll(event_loop, now);
        if let Some(dock) = &mut self.session.dock
            && (dock.titles.poll_tooltip(dock.input_clock.elapsed())
                | dock
                    .input
                    .poll_timers(&mut dock.dock, dock.input_clock.elapsed()))
        {
            self.request_dock_redraw();
        }
        self.run_dock_effects(event_loop, Vec::new());
        self.focus_visible_popup();
        // A popup can gain focus in the same event batch that its owner loses it.
        // Use native focus here even if the app intercepted the focus event.
        if std::mem::take(&mut self.check_popup_lifetimes) {
            self.dismiss_inactive_popups(event_loop);
        }
        self.settle_overlay_modal_focus(event_loop);
        if std::mem::take(&mut self.overlay_hover_dirty) {
            self.rehit_stationary_primary_mouse(event_loop);
        }
        let file_drop_deadline = self.prune_file_drops(now);
        let hovering_files = self.dispatch_file_batch(event_loop);
        self.settle_native_drags(event_loop);
        self.drain_transferred_drag_events(event_loop);
        let now = Instant::now();
        let dock_semantics_changed = self.flush_pending_semantics(event_loop, now);
        let modal = self.session.modal_input_lock();
        if modal.is_some()
            && (self.session.dock_modal_pane().is_some()
                || self.session.modal_blocks_window(HostWindowId::PRIMARY))
        {
            let _ = self.cancel_dock_pointer(event_loop, HostWindowId::PRIMARY);
        }
        let modal = self.session.modal_input_lock();
        let mut blocked_ime = std::mem::take(&mut self.window_ids);
        blocked_ime.extend(self.session.windows.iter().filter_map(|(&id, window)| {
            let blocked = !self.session.popup_route_is_live(id)
                || modal.is_some_and(|lock| lock.blocks_target(&self.session, id, window.active));
            #[cfg(target_os = "windows")]
            let blocked = blocked || self.session.windows_ime_input_denied(id);
            blocked.then_some(id)
        }));
        if dock_semantics_changed
            || self
                .session
                .dock
                .as_ref()
                .is_some_and(|dock| dock.a11y.needs_publish())
        {
            self.publish_dock_accessibility(now);
        }
        let host = &mut self.session;
        let mut a11y_deadline = host
            .dock
            .as_ref()
            .and_then(|dock| dock.a11y.next_scroll_update);
        let mut retry_platform_release = host.pointer_lock.retry(&mut host.windows);
        for (&id, window) in &mut host.windows {
            if !(window.retiring || id == HostWindowId::PRIMARY && host.dock.is_some())
                && !window
                    .active
                    .is_some_and(|surface| self.semantic_flushes.contains_key(&surface))
            {
                let active = window.active_surface(&mut host.surfaces);
                let next = window.publish_accessibility(active, &mut self.app, &mut host.text, now);
                a11y_deadline = a11y_deadline.into_iter().chain(next).min();
            }
            let ui = window
                .active
                .and_then(|surface| host.surfaces.get_mut(&surface).map(|(ui, _)| ui.as_mut()));
            if blocked_ime.contains(&id) {
                window.retire_ime_session(ui);
            } else {
                window.validate_ime_session(ui);
            }
            window.finish_ime_event_batch();
            if !window.retiring {
                retry_platform_release |= window.ime_disable_pending();
            }
        }
        blocked_ime.clear();
        self.window_ids = blocked_ime;
        #[cfg(feature = "backend-wgpu")]
        if let Some(gpu) = &mut self.session.rendering.gpu {
            gpu.recall_staging();
        }
        #[cfg(feature = "backend-wgpu")]
        if let Err(error) = self.recover_gpu(Instant::now()) {
            self.gpu_error(&error.to_string());
            self.session.fatal = Some(error);
            self.force_shutdown(event_loop);
        }
        if self.session.exiting
            && (self.session.windows.is_empty()
                || self
                    .session
                    .shutdown_deadline
                    .is_some_and(|deadline| Instant::now() >= deadline))
        {
            event_loop.exit();
            return;
        }
        let draining = self.session.windows.values().any(|window| window.retiring);
        let interval = if draining {
            Some(4)
        } else if hovering_files {
            Some(16)
        } else {
            None
        };
        let now = Instant::now();
        #[cfg(feature = "backend-wgpu")]
        let gpu_retry = self
            .gpu_recovery
            .deadline()
            .filter(|_| !self.session.exiting && !self.session.rendering.gpu_suspended);
        #[cfg(not(feature = "backend-wgpu"))]
        let gpu_retry = None;
        let dock_scroll = self
            .session
            .dock
            .as_ref()
            .and_then(|dock| {
                self.session
                    .drag
                    .native
                    .instant_at(dock.scroll.deadline_ns()?)
            })
            .into_iter()
            .chain(
                self.session
                    .windows
                    .values()
                    .filter_map(|window| window.trackpad.next_unphased_deadline()),
            )
            .min();
        let dock_timer = self.session.dock.as_ref().and_then(|dock| {
            dock.dock
                .next_timer_deadline()
                .into_iter()
                .chain(dock.titles.tooltip_deadline)
                .min()
                .map(|due| dock.input_clock + due)
        });
        let raw_release_deadline = match raw_release_wait {
            RawReleaseWait::Until(due) => Some(due),
            RawReleaseWait::None | RawReleaseWait::Poll => None,
        };
        let mut deadline = interval
            .map(|ms| now + Duration::from_millis(ms))
            .into_iter()
            .chain(gpu_retry)
            .chain(dock_scroll)
            .chain(dock_timer)
            .chain(a11y_deadline)
            .chain(
                self.semantic_flushes
                    .values()
                    .map(|retry| retry.unwrap_or(now)),
            )
            .chain(raw_release_deadline)
            .chain(file_drop_deadline)
            .chain(retry_platform_release.then(|| now + PLATFORM_RETRY_DELAY))
            .chain(self.session.shutdown_deadline)
            .min();
        let modal = self.session.modal_input_lock();
        if modal.is_some()
            && (self.session.dock_modal_pane().is_some()
                || self.session.modal_blocks_window(HostWindowId::PRIMARY))
        {
            let _ = self.cancel_dock_pointer(event_loop, HostWindowId::PRIMARY);
        }
        let host = &mut self.session;
        let mut expired_shortcuts = Vec::new();
        for (&id, window) in &host.windows {
            if window.retiring
                || modal.is_some_and(|lock| lock.blocks_target(host, id, window.active))
            {
                continue;
            }
            let Some((_, ui)) = window.active_surface(&mut host.surfaces) else {
                continue;
            };
            if ui.shortcut_deadline().is_some_and(|due| due <= now) {
                expired_shortcuts.push(id);
            } else {
                if ui.advance_shortcut_clock(now) {
                    window.request_redraw();
                }
                deadline = deadline.into_iter().chain(ui.shortcut_deadline()).min();
            }
        }
        for (&id, window) in &mut host.windows {
            if window.retiring
                || window.occluded
                || window.coordinates.pixels.contains(&0)
                || window.window.is_minimized() == Some(true)
            {
                continue;
            }
            #[cfg(feature = "backend-wgpu")]
            if !window.has_cpu_presenter() {
                if host
                    .rendering
                    .gpu
                    .as_ref()
                    .is_none_or(|gpu| gpu.errors.is_lost())
                    || window.surface_schedule.configuration_rejected
                {
                    continue;
                }
                deadline = deadline.into_iter().chain(window.surface_wake(now)).min();
                if window.surface_schedule.retry_at.is_some() {
                    continue;
                }
            }
            deadline = deadline
                .into_iter()
                .chain(window.ime_enable_wake(now))
                .min();
            let (timer_due, timer_deadline) = window_control_timer(
                id,
                window.pending.or(window.active),
                host.dock.as_deref(),
                &host.surfaces,
                now,
            );
            let (caret_changed, caret_deadline) =
                window
                    .active_surface(&mut host.surfaces)
                    .map_or((false, None), |(_, ui)| {
                        if ui.virtual_clock_active() {
                            (false, None)
                        } else {
                            window.caret_clock.tick_for_wait(ui, now)
                        }
                    });
            if timer_due || caret_changed {
                window.request_redraw();
            }
            #[cfg(feature = "backend-cpu")]
            if let Some(sim) = window.sim_frame_at {
                if sim <= now {
                    window.sim_frame_at = None;
                    #[cfg(target_os = "windows")]
                    host.modal_redraw.schedule(&window.window, None);
                    window.request_redraw();
                } else {
                    deadline = deadline.into_iter().chain(Some(sim)).min();
                }
            }
            deadline = deadline
                .into_iter()
                .chain(window.redraw_before(now, timer_deadline))
                .chain(window.redraw_before(now, caret_deadline))
                .min();
            #[cfg(feature = "backend-wgpu")]
            if !window.has_cpu_presenter()
                && let Some(at) = window.redraw_deadline(now)
            {
                if at <= now {
                    window.pacing.timer_redraw();
                    #[cfg(target_os = "windows")]
                    host.modal_redraw.schedule(&window.window, None);
                    self.timer_frames.push(window.window.id());
                } else {
                    deadline = deadline.into_iter().chain(Some(at)).min();
                }
            }
        }
        for id in expired_shortcuts {
            self.advance_window_shortcut_clock(event_loop, id, now);
            if !self.session.modal_blocks_target(id, None)
                && let Some((_, _, ui, _)) = self.session.active_mut(id)
            {
                deadline = deadline.into_iter().chain(ui.shortcut_deadline()).min();
            }
        }
        #[cfg(target_os = "windows")]
        drop(ime_busy);
        #[cfg(feature = "backend-wgpu")]
        if self.drain_timer_frames(|driver, native| {
            driver.route_window_event(
                event_loop,
                native,
                winit::event::WindowEvent::RedrawRequested,
            );
        }) {
            // Timer frames can publish new animation or surface deadlines in this batch.
            deadline = Some(now);
        }
        if raw_release_wait == RawReleaseWait::Poll {
            event_loop.set_control_flow(ControlFlow::Poll);
        } else {
            super::super::window::wait_until(event_loop, now, deadline);
        }
    }

    #[cfg(feature = "backend-wgpu")]
    fn drain_timer_frames(
        &mut self,
        mut redraw: impl FnMut(&mut Self, winit::window::WindowId),
    ) -> bool {
        if self.timer_frames.is_empty() {
            return false;
        }
        let mut pending = std::mem::take(&mut self.timer_frames);
        for native in pending.drain(..) {
            redraw(self, native);
        }
        self.timer_frames = pending;
        true
    }
}

#[cfg(feature = "backend-wgpu")]
fn present_clear(
    window: &super::super::window::NativeWindow,
    gpu: &mut super::super::SharedGpuContext,
    frame: wgpu::SurfaceTexture,
    clear_color: wgpu::Color,
    scopes: &mut Option<GpuErrorScopes>,
) -> Result<bool, HostError> {
    let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some(debug_labels::VIEW_HOST_SURFACE),
        ..Default::default()
    });
    let mut encoder = gpu
        .device
        .create_command_encoder(&debug_labels::encoder_descriptor(
            debug_labels::ENCODER_HOST_FRAME,
        ));
    let mut frame_encoder = EncoderDebugGroup::new(&mut encoder, debug_labels::GROUP_HOST_FRAME);
    drop(
        frame_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(debug_labels::PASS_HOST_CLEAR),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear_color),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }),
    );
    drop(frame_encoder);
    if submit_encoder(
        &mut gpu.submissions,
        (&gpu.device, &gpu.queue),
        &gpu.errors,
        scopes,
        encoder,
    )?
    .is_none()
        || !gpu.recall_staging()
    {
        return Ok(false);
    }
    window.window.pre_present_notify();
    gpu.queue.present(frame);
    Ok(true)
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
#[allow(clippy::too_many_arguments)]
fn resolve_dock_focus_target(
    modal_pane: Option<SurfaceId>,
    requested_pane: Option<SurfaceId>,
    previous: Option<SurfaceId>,
    overlay: Option<SurfaceId>,
    has_active_overlay_menu: bool,
    overlay_modal_return_surface: &mut Option<SurfaceId>,
    available: impl Fn(SurfaceId) -> bool,
    first_pane: impl Fn(Option<SurfaceId>) -> Option<SurfaceId>,
) -> Option<SurfaceId> {
    if modal_pane.is_some() {
        modal_pane
    } else if requested_pane.is_some() {
        *overlay_modal_return_surface = None;
        requested_pane
    } else if let Some(return_surface) =
        ((overlay.is_some() && previous == overlay && !has_active_overlay_menu)
            || previous.is_some_and(|surface| !available(surface)))
        .then(|| overlay_modal_return_surface.take())
        .flatten()
    {
        Some(return_surface)
            .filter(|&surface| Some(surface) != overlay && available(surface))
            .or_else(|| first_pane(overlay))
            .or_else(|| previous.filter(|&surface| available(surface)))
    } else {
        if previous != overlay {
            *overlay_modal_return_surface = None;
        }
        previous
            .filter(|&surface| available(surface))
            .or_else(|| first_pane(None))
    }
}

fn update_overlay_modal_return_surface(
    overlay_modal_return_surface: &mut Option<SurfaceId>,
    overlay: Option<SurfaceId>,
    overlay_modal: bool,
    previous: Option<SurfaceId>,
    target: Option<SurfaceId>,
) {
    if overlay_modal && target == overlay {
        if let Some(prev) = previous.filter(|&surface| Some(surface) != overlay) {
            *overlay_modal_return_surface = Some(prev);
        }
    } else if target.is_some() && target != overlay {
        *overlay_modal_return_surface = None;
    }
}

#[cfg(all(test, feature = "backend-wgpu"))]
#[path = "test_support/native_gpu_submission.rs"]
mod native_gpu_submission;

#[cfg(test)]
#[path = "test_support/native_frame.rs"]
mod native_frame;

#[cfg(all(
    test,
    feature = "devtools",
    any(feature = "backend-wgpu", feature = "backend-cpu")
))]
#[path = "test_support/pane_scheduling.rs"]
mod pane_scheduling;

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{
        GamepadRepeatSettings, InputEvent, NavDirection, NodeKind, NodeStyle, SeatId, UiTree,
    };

    #[cfg(feature = "backend-cpu")]
    #[test]
    fn dock_card_damage_matches_cold_capture_after_each_visual_change() {
        use super::super::dock_damage::DockDamage;
        use crate::session::{
            DockChromeTheme, DockHeaderActionVisual, DockTabDecoration, HeaderActionId,
            HeaderActionSlot, HostConfig, SurfaceCoordinates,
        };
        use dockspace::{DockLayout, DockNode, EdgeInsets, ItemId};
        use fret_cpu::{CpuTarget, CpuUiRenderer};
        use fret_render::{Color, Icon, IconPath, IconStyle};

        const SIZE: [u32; 2] = [420, 144];
        let coordinates = SurfaceCoordinates::new(SIZE, 1., 1.);
        let mapping = coordinates.mapping();
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut host = HostSession::new(HostConfig::default(), ui);
        host.text_cache_mut()
            .register_font_bytes(ttf_noto_sans::REGULAR);
        let pane = SurfaceId::ROOT;
        let item = ItemId::try_new(pane.0).unwrap();
        host.set_dockspace(DockLayout::single(DockNode::tabs([item])))
            .unwrap();
        let mut config = host.dock_layout_config().unwrap().clone();
        config.surface_padding = EdgeInsets::uniform(6.);
        host.set_dock_layout_config(config).unwrap();
        let mut palette = DockChromeTheme::dark();
        palette.group_corner_radius = 6.;
        palette.group_border = Some(Color::WHITE);
        palette.canvas_backdrop = Some(Color::BLACK);
        let action = HeaderActionId::Pin;
        host.set_dock_header_actions(
            host.dock_tabs_node(pane).unwrap(),
            &[],
            &[HeaderActionSlot::new(action, 28., 1)],
        )
        .unwrap();
        let icon = |path: &'static str| Icon::new([IconPath::new(path, IconStyle::Fill)]);
        let first = icon("M2 2H22V22H2Z");
        let second = icon("M12 2L22 22H2Z");
        let mut tab = DockTabDecoration::default().with_icon(Some(first.clone()));
        let mut damage = DockDamage::default();
        let mut renderer = CpuUiRenderer::new();
        let [width, height] = SIZE;
        let mut pixels = vec![0; (width * height * 4) as usize];
        for frame in 0..9 {
            match frame {
                1 => tab = tab.with_dirty(true),
                2 => tab = tab.with_icon(Some(second.clone())),
                3 => host.set_dock_header_action_visual(
                    action,
                    DockHeaderActionVisual::default().with_icon(Some(first.clone())),
                ),
                4 => palette.group_border = Some(Color::from_srgb8(130, 150, 170, 255)),
                5 => tab = tab.with_dirty(false),
                6 => palette.group_corner_radius = 12.,
                7 => palette.canvas_backdrop = Some(Color::from_srgb8(30, 31, 35, 255)),
                _ => {}
            }
            host.set_dock_chrome(Some(palette), Default::default())
                .unwrap();
            host.set_dock_tab_decoration(pane, tab.clone()).unwrap();
            let cold = host.capture_dock_composite(&mut (), coordinates).unwrap();
            let dock = host.dock.as_mut().unwrap();
            let solved = dock
                .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
                .unwrap();
            let mut list = DrawList::new();
            list.set_font_scope(host.text.font_scope());
            damage.begin(true, list.font_scope());
            // Reuse the captured pane list so only the host chrome can dirty pixels.
            compose_surface(&mut list, mapping, |list| {
                paint_dock_window(
                    &solved,
                    &mut Painter {
                        list,
                        text: &mut host.text,
                        titles: &mut dock.titles,
                        strips: solved.strips(),
                        layout: Some(solved.layout()),
                        scale: 1.,
                        palette,
                        chrome: Some(damage.chrome()),
                        pane: |placement, list: &mut DrawList, _: &mut TextLayoutCache| {
                            compose_pane(list, &host.surfaces[&pane].0.list, placement, |slot| slot)
                        },
                    },
                )
            })
            .unwrap();
            let region = damage.finish(mapping);
            let stats = renderer
                .render(
                    &list,
                    CpuTarget {
                        pixels: &mut pixels,
                        width,
                        height,
                        stride: width as usize * 4,
                        format: Default::default(),
                        scale_factor: 1.,
                    },
                    region,
                    &host.text,
                )
                .unwrap();
            if (1..=6).contains(&frame) {
                assert!(
                    (1..(width * height) as usize).contains(&stats.pixels_touched),
                    "frame {frame}: {region:?}"
                );
            } else if frame == 8 {
                assert!(region.is_empty());
            }
            assert!(
                pixels == cold.rgba(),
                "frame {frame}, first differing byte {:?}",
                pixels.iter().zip(cold.rgba()).position(|(a, b)| a != b)
            );
            damage.commit();
        }
    }

    #[test]
    fn redraw_cancels_a_failed_acquisition_but_not_a_pending_native_release() {
        use super::super::input::{apply_input_lock, failed_lock_acquisition};

        let tree = UiTree::new();
        for request in [false, true] {
            let mut cancellations = Vec::new();
            assert!(finish_presentation(
                &mut cancellations,
                |_| true,
                |_| Some(request),
                |cancellations, response| {
                    let applied =
                        apply_input_lock(&tree, response.pointer_lock, None, |lock, _, _| {
                            assert_eq!(lock, request);
                            false
                        });
                    if failed_lock_acquisition(response.pointer_lock, applied) {
                        cancellations.push(super::super::drag::MOUSE_CANCEL);
                    }
                },
            ));
            assert_eq!(cancellations.len(), usize::from(request));
        }
    }

    #[cfg(feature = "backend-wgpu")]
    #[test]
    fn warmed_timer_redraw_dispatch_reuses_its_window_queue() {
        use crate::session::{HostConfig, HostSession};
        use winit::window::WindowId;

        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let session =
            HostSession::new_with_fonts(HostConfig::default(), ui, crate::FontPolicy::BundledOnly);
        let mut driver = Driver::new(session, ());
        let windows = [1, 2, 3].map(WindowId::from_raw);
        let tick = |driver: &mut Driver<()>| {
            driver.timer_frames.extend(windows);
            let mut dispatched = 0;
            assert!(driver.drain_timer_frames(|_, id| {
                assert_eq!(id, windows[dispatched]);
                dispatched += 1;
            }));
            assert_eq!(dispatched, windows.len());
        };
        tick(&mut driver);
        let allocations = allocation_counter::measure(|| {
            for _ in 0..1_000 {
                tick(&mut driver);
            }
        });
        assert_eq!(allocations.count_total, 0);
    }

    #[test]
    fn session_profiles_admission_layout_and_extraction_in_order() {
        use fret_render::{ProfileEvent::*, ProfileSpan::*, RecordingProfiler};
        use std::sync::{Arc, Mutex};
        struct Shared(Arc<Mutex<RecordingProfiler>>);
        impl ProfilerSink for Shared {
            fn enter(&mut self, span: ProfileSpan) {
                self.0.lock().unwrap().enter(span);
            }
            fn exit(&mut self, span: ProfileSpan) {
                self.0.lock().unwrap().exit(span);
            }
        }
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut host =
            HostSession::new_with_fonts(Default::default(), ui, crate::FontPolicy::BundledOnly);
        assert!(host.take_profiler().is_none());
        let log = Arc::new(Mutex::new(RecordingProfiler::default()));
        host.set_profiler(Some(Box::new(Shared(log.clone()))));
        let input = SurfaceFrameInput::new(
            root,
            fret_core::layout::ViewportMetrics::new([64.0; 2]),
            1.0,
            0.0,
        );
        let run = |host: &mut HostSession| {
            let (ui, _) = host.surfaces.get_mut(&SurfaceId::ROOT).unwrap();
            let now = ui.clock.instant_at(Duration::ZERO).unwrap();
            ui.with_redraw_epoch(|ui| {
                let frame = RedrawActions {
                    profiler: &mut host.profiler,
                    services: (&mut host.clipboard).into(),
                    commands: &mut Vec::new(),
                }
                .admit(SurfaceId::ROOT, ui, &mut (), &mut host.text, input, now)?;
                finish_surface_frame(
                    ui,
                    SurfaceId::ROOT,
                    input,
                    frame,
                    &mut host.text,
                    &mut (),
                    profile_sink(&mut host.profiler),
                )
            })
            .unwrap()
        };
        assert!(run(&mut host).repainted);
        assert_eq!(
            log.lock().unwrap().events(),
            [
                Enter(Flush),
                Exit(Flush),
                Enter(Layout),
                Exit(Layout),
                Enter(Extract),
                Exit(Extract)
            ]
        );
        log.lock().unwrap().clear();
        assert!(!run(&mut host).repainted);
        assert_eq!(
            log.lock().unwrap().events(),
            [Enter(Flush), Exit(Flush), Enter(Layout), Exit(Layout)]
        );
        assert!(host.take_profiler().is_some());
        assert!(host.take_profiler().is_none());
    }

    #[test]
    fn native_redraw_catches_up_real_motion_after_a_pause_and_clamps_sim() {
        use fret_core::ClockDomain;
        use fret_core::layout::ViewportMetrics;

        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let start = ui.clock.instant_at(Duration::ZERO).unwrap();
        let mut previous = None;
        let mut clipboard = super::super::super::ClipboardService::default();
        let mut commands = Vec::new();
        let mut actions = RedrawActions {
            profiler: &mut None,
            services: (&mut clipboard).into(),
            commands: &mut commands,
        };
        let mut text = TextLayoutCache::new();
        for now in [start, start + Duration::from_secs(3)] {
            let (real, sim_step) = sample_frame_clock(&mut previous, now);
            let input =
                SurfaceFrameInput::new(root, ViewportMetrics::new([64.0; 2]), 1.0, sim_step);
            ui.with_redraw_epoch(|ui| {
                let frame = actions.admit(SurfaceId::ROOT, ui, &mut (), &mut text, input, real)?;
                finish_surface_frame(
                    ui,
                    SurfaceId::ROOT,
                    input,
                    frame,
                    &mut text,
                    &mut (),
                    profile_sink(actions.profiler),
                )
            })
            .unwrap();
        }
        assert_eq!(
            ui.tree.motion_time_in(ClockDomain::Real),
            Duration::from_secs(3)
        );
        assert_eq!(ui.tree.motion_time_in(ClockDomain::Sim).as_secs_f32(), 0.1);
    }

    #[test]
    fn abandoned_redraw_advances_next_native_epoch() {
        use fret_core::{ClockDomain, layout::ViewportMetrics};

        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let start = ui.clock.instant_at(Duration::ZERO).unwrap();
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([64.0; 2]), 1.0, 0.0);
        let mut clipboard = super::super::super::ClipboardService::default();
        let mut commands = Vec::new();
        let mut actions = RedrawActions {
            profiler: &mut None,
            services: (&mut clipboard).into(),
            commands: &mut commands,
        };
        let mut text = TextLayoutCache::new();

        for abandon_with_error in [false, true] {
            let pending = ui.join_frame_epoch(None);
            let result = ui.with_redraw_epoch(|ui| {
                let admitted =
                    actions.admit(SurfaceId::ROOT, ui, &mut (), &mut text, input, start)?;
                assert_eq!(admitted.frame_epoch, pending);
                assert_eq!(ui.tree.active_frame_epoch(), Some(pending));
                if abandon_with_error {
                    Err(HostError::BackendUnavailable)
                } else {
                    Ok(())
                }
            });
            assert_eq!(result.is_err(), abandon_with_error);
            assert_eq!(ui.tree.active_frame_epoch(), None);
            assert_eq!(ui.next_native_frame_epoch(), pending + 1);
        }

        let scratch = ui.tree.push_scratch_str("discarded redraw").unwrap();
        let last = ui.controls.frame_counter();
        ui.with_redraw_epoch(|ui| {
            let frame = actions.admit(
                SurfaceId::ROOT,
                ui,
                &mut (),
                &mut text,
                input,
                start + Duration::from_secs(2),
            )?;
            assert_eq!(ui.controls.frame_counter(), last + 1);
            assert_eq!(ui.tree.resolve_str(&[], scratch), None);
            finish_surface_frame(
                ui,
                SurfaceId::ROOT,
                input,
                frame,
                &mut text,
                &mut (),
                profile_sink(actions.profiler),
            )
        })
        .unwrap();
        assert_eq!(
            ui.tree.motion_time_in(ClockDomain::Real),
            Duration::from_secs(2)
        );
    }

    #[cfg(feature = "backend-wgpu")]
    #[test]
    fn gpu_texture_uploads_are_profiled_as_preparation() {
        use crate::session::{SharedGpuConfig, SharedGpuContext};
        use fret_render::{ProfileEvent::*, ProfileSpan::Prepare, RecordingProfiler, TextureId};
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::NOOP;
        descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
        let instance = wgpu::Instance::new(descriptor);
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let config = SharedGpuConfig::new(instance, adapter, device, queue, Default::default());
        let mut gpu = SharedGpuContext::from_shared(&config).unwrap().unwrap();
        let mut uploads = crate::TextureUploads::default();
        uploads.upload_rgba8(TextureId(1), 1, 1, &[255; 4]).unwrap();
        let mut log = RecordingProfiler::default();
        sync_gpu_uploads(&mut gpu, &uploads, Some(&mut log)).unwrap();
        assert_eq!(log.events(), [Enter(Prepare), Exit(Prepare)]);
    }

    #[cfg(feature = "backend-wgpu")]
    #[test]
    fn rejected_window_submission_reuploads_glyphs_and_reuses_the_ring() {
        use fret_render::{Color, Icon, IconPath, IconStyle, Rect, UiSurface};
        use fret_wgpu::{StagingRing, WgpuUiRenderer};

        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::NOOP;
        descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
        let adapter = pollster::block_on(
            wgpu::Instance::new(descriptor).request_adapter(&Default::default()),
        )
        .unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut pass = renderer.create_pass_state();
        let mut staging = StagingRing::new(&device);
        let mut submissions = WindowSubmissions::default();
        let errors = std::sync::Arc::new(DeviceErrorState::default());
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 32,
                height: 32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let mut list = DrawList::new();
        list.push_quad(
            Rect::new(0.0, 0.0, 32.0, 32.0),
            Color::BLACK,
            Default::default(),
            1.0,
            Default::default(),
        );
        let icon = Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]);
        list.push_icon(&icon, Rect::new(4.0, 4.0, 24.0, 24.0), Color::WHITE);
        let screen = UiSurface::Offscreen {
            width: 32.0,
            height: 32.0,
            scale_factor: 1.0,
        };
        let fonts = TextLayoutCache::new();
        let mut atlas_bytes = 0;
        for (rejected, expect_upload) in [(true, true), (false, true), (false, false)] {
            let mut scopes = Some(GpuErrorScopes::new(&device));
            let mut encoder = device.create_command_encoder(&Default::default());
            if rejected {
                let buffer = |usage| {
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: None,
                        size: 4,
                        usage,
                        mapped_at_creation: false,
                    })
                };
                let source = buffer(wgpu::BufferUsages::COPY_SRC);
                let destroyed = buffer(wgpu::BufferUsages::COPY_DST);
                encoder.copy_buffer_to_buffer(&source, 0, &destroyed, 0, 4);
                destroyed.destroy();
            }
            let mut log = fret_render::RecordingProfiler::default();
            let result = WindowEncoder {
                encoder,
                scopes: &mut scopes,
                device: &device,
                queue: &queue,
                errors: &errors,
                submissions: &mut submissions,
                staging: &mut staging,
            }
            .submit_ring(
                &mut renderer,
                WindowDraw {
                    profiler: Some(&mut log),
                    pass: &mut pass,
                    texture: &texture,
                    clear_color: wgpu::Color::BLACK,
                    list: &list,
                    screen,
                    fonts: &fonts,
                },
                |frame| {
                    let stats = frame.stats();
                    assert_eq!(stats.glyph_instances, 1);
                    assert_eq!(frame.batch_trace().count(), 1);
                    if rejected {
                        atlas_bytes = stats.atlas_upload_bytes;
                        assert!(atlas_bytes > 0);
                    }
                    assert_eq!(
                        stats.atlas_upload_bytes,
                        if expect_upload { atlas_bytes } else { 0 }
                    );
                    assert_eq!(frame.reused_prepare(), !expect_upload);
                },
                |_, _| {},
            );
            use fret_render::{ProfileEvent::*, ProfileSpan::*};
            assert_eq!(
                log.events(),
                [Enter(Prepare), Exit(Prepare), Enter(Record), Exit(Record)]
            );
            if rejected {
                assert!(matches!(result, Err(HostError::Gpu(_))));
            } else {
                assert!(result.unwrap().is_some());
            }
            assert!(!errors.is_lost());
        }
        assert!(staging.resident_chunks() <= 1);
    }

    #[test]
    fn native_redraw_schedules_a_core_only_one_shot_deadline() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let start = ui.clock.instant_at(Duration::ZERO).unwrap();
        ui.tree.sample_frame_time(0);
        let _ = ui.tree.dispatch(
            root,
            InputEvent::GamepadNavigationHold {
                seat: SeatId::PRIMARY,
                direction: Some(NavDirection::Right),
            },
            Default::default(),
        );
        let _ = ui.tree.tick_animations(0.0);
        let due = start + GamepadRepeatSettings::default().initial_delay;

        assert_eq!(ui.control_timer_deadline(start), None);
        assert_eq!(ui.next_deadline(start), Some(due));
        assert_eq!(control_timer_redraw([&ui], start), (false, Some(due)));
        assert_eq!(control_timer_redraw([&ui], due), (true, None));
    }

    #[test]
    fn overlay_modal_restores_previous_document_b_instead_of_empty_overlay_or_document_a() {
        const DOC_A: SurfaceId = SurfaceId::ROOT;
        const DOC_B: SurfaceId = SurfaceId(2);
        const OVERLAY: SurfaceId = SurfaceId(3);

        let all_panes = [DOC_A, DOC_B, OVERLAY];
        let mut return_surface = None;

        // 1. User focuses Document B, then an overlay modal claims dock focus.
        update_overlay_modal_return_surface(
            &mut return_surface,
            Some(OVERLAY),
            true,
            Some(DOC_B),
            Some(OVERLAY),
        );
        assert_eq!(return_surface, Some(DOC_B));

        // 2. Subsequent redraw while the overlay modal is still open preserves Document B.
        update_overlay_modal_return_surface(
            &mut return_surface,
            Some(OVERLAY),
            true,
            Some(OVERLAY),
            Some(OVERLAY),
        );
        assert_eq!(return_surface, Some(DOC_B));
        let during_modal = resolve_dock_focus_target(
            Some(OVERLAY),
            None,
            Some(OVERLAY),
            Some(OVERLAY),
            false,
            &mut return_surface,
            |s| all_panes.contains(&s),
            |exclude| all_panes.into_iter().find(|&s| Some(s) != exclude),
        );
        assert_eq!(during_modal, Some(OVERLAY));
        assert_eq!(return_surface, Some(DOC_B));

        // 3. Closing the overlay modal restores Document B (not empty overlay or Document A).
        let after_close = resolve_dock_focus_target(
            None,
            None,
            Some(OVERLAY),
            Some(OVERLAY),
            false,
            &mut return_surface,
            |s| all_panes.contains(&s),
            |exclude| all_panes.into_iter().find(|&s| Some(s) != exclude),
        );
        assert_eq!(after_close, Some(DOC_B));
        assert_eq!(return_surface, None);

        // 4. If Document B closed while the overlay modal was open, fall back to Document A.
        return_surface = Some(DOC_B);
        let remaining = [DOC_A, OVERLAY];
        let fallback = resolve_dock_focus_target(
            None,
            None,
            Some(OVERLAY),
            Some(OVERLAY),
            false,
            &mut return_surface,
            |s| remaining.contains(&s),
            |exclude| remaining.into_iter().find(|&s| Some(s) != exclude),
        );
        assert_eq!(fallback, Some(DOC_A));
        assert_eq!(return_surface, None);

        // 5. Explicit pending focus overrides and clears return_surface.
        return_surface = Some(DOC_B);
        let explicit = resolve_dock_focus_target(
            None,
            Some(DOC_A),
            Some(OVERLAY),
            Some(OVERLAY),
            false,
            &mut return_surface,
            |s| all_panes.contains(&s),
            |exclude| all_panes.into_iter().find(|&s| Some(s) != exclude),
        );
        assert_eq!(explicit, Some(DOC_A));
        assert_eq!(return_surface, None);

        // 6. Active overlay menu holds focus on the overlay without consuming return_surface.
        return_surface = Some(DOC_B);
        let while_menu = resolve_dock_focus_target(
            None,
            None,
            Some(OVERLAY),
            Some(OVERLAY),
            true,
            &mut return_surface,
            |s| all_panes.contains(&s),
            |exclude| all_panes.into_iter().find(|&s| Some(s) != exclude),
        );
        assert_eq!(while_menu, Some(OVERLAY));
        assert_eq!(return_surface, Some(DOC_B));

        // 7. Non-modal focus on the overlay with no saved return surface stays on overlay.
        return_surface = None;
        let non_modal = resolve_dock_focus_target(
            None,
            None,
            Some(OVERLAY),
            Some(OVERLAY),
            false,
            &mut return_surface,
            |s| all_panes.contains(&s),
            |exclude| all_panes.into_iter().find(|&s| Some(s) != exclude),
        );
        assert_eq!(non_modal, Some(OVERLAY));
    }
}
