//! Dock capture, pane scheduling and staged display list composition.

use super::*;

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) fn paint_dock_window<F>(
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
    crate::session::driver::dock_paint::paint_window(surface, painter)?;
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
        coordinates: crate::session::SurfaceCoordinates,
    ) -> Result<crate::session::DockComposite, HostError> {
        self.capture_dock_composite_with_limits(app, coordinates, Default::default())
    }

    /// Like [Self::capture_dock_composite], with tighter output limits. Preflight errors
    /// leave the session and application untouched.
    #[cfg(feature = "backend-cpu")]
    pub fn capture_dock_composite_with_limits(
        &mut self,
        app: &mut impl HostApp,
        coordinates: crate::session::SurfaceCoordinates,
        limits: crate::session::DockCaptureLimits,
    ) -> Result<crate::session::DockComposite, HostError> {
        let size = coordinates.pixels;
        limits.validate(size, coordinates.scale())?;
        let mapping = coordinates.mapping();
        let mut dock = self.dock.as_ref().ok_or(HostError::Dock)?.capture_copy()?;
        let environment = crate::session::HostEnvironment {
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
                        let id = solved.surface_id(&dock, pane.item());
                        let (ui, _) = self
                            .surfaces
                            .get_mut(&id)
                            .ok_or(HostError::MissingSurface(id))?;
                        app.prepare_surface(id, ui);
                        let mut input =
                            crate::session::window::pane_frame_input(pane, ui, 0., mapping);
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
                                    [pane.layout_bounds().width, pane.layout_bounds().height],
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
        cpu.renderer.set_crisp_edges(self.config.crisp_edges);
        cpu.renderer
            .glyph_cache_mut()
            .set_text_render_mode(self.config.text_render_mode);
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
        Ok(crate::session::DockComposite { size, rgba })
    }

    /// Advances every visible pane of the primary dock through the production
    /// `PaneScheduling`, `PaneWakeStats`, and display-list composition path
    /// without opening a native window.
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub fn step_dock_frame(
        &mut self,
        app: &mut impl HostApp,
        coordinates: crate::session::SurfaceCoordinates,
    ) -> Result<(), HostError> {
        self.step_dock_frame_with_dt(app, coordinates, 0.)
    }

    /// Like [`Self::step_dock_frame`], advancing the headless monotonic clock by `dt_seconds`
    /// so timers and caret blink deadlines settle deterministically without sleeping.
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub fn step_dock_frame_with_dt(
        &mut self,
        app: &mut impl HostApp,
        coordinates: crate::session::SurfaceCoordinates,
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
    pub(in crate::session::driver) fn step_dock_frame_inner<A: HostApp>(
        &mut self,
        app: &mut A,
        coordinates: crate::session::SurfaceCoordinates,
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
        let environment = crate::session::HostEnvironment {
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
                let mut input = crate::session::window::pane_frame_input(pane, ui, dt, mapping);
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
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) struct PaneFrame {
    pub(super) surface: SurfaceId,
    pub(super) pane: fret_dockspace::PanePlacement,
    pub(super) mapping: fret_render::SurfaceMapping,
    pub(super) input: SurfaceFrameInput,
    pub(super) now: Instant,
    #[cfg(feature = "backend-cpu")]
    pub(super) track_damage: bool,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) struct PaneOutput {
    pub(super) next: bool,
    pub(super) siblings: Vec<SurfaceId>,
    pub(super) commit: Option<crate::session::scheduling::StagedPaneCommit>,
    #[cfg(feature = "backend-cpu")]
    pub(super) damage: DamageRegion,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
pub(in crate::session::driver) struct ComposedDock {
    panes: crate::session::scheduling::StagedDockPanes,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
impl ComposedDock {
    pub(in crate::session::driver) fn commit(
        mut self,
        surfaces: &mut Surfaces,
        pool: &mut crate::session::scheduling::StagedDockPanes,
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

    pub(in crate::session::driver) fn abort(
        mut self,
        pool: &mut crate::session::scheduling::StagedDockPanes,
    ) {
        self.panes.clear();
        *pool = self.panes;
    }
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) fn retain_undelivered_siblings(surfaces: &mut Surfaces, siblings: Vec<SurfaceId>) {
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
    palette: crate::session::DockChromeTheme,
    #[cfg(feature = "backend-cpu")]
    track_damage: bool,
    #[cfg(feature = "backend-cpu")]
    mapping_matches: bool,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
impl PaneFrame {
    pub(super) fn redraw<A: HostApp>(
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
                input.force_extract
                    || !frame.repainted() && ui.list.revision() != previous_revision,
            )
        } else {
            DamageRegion::EMPTY
        };

        let next = redraw_after_frame(ui, requests.redraw, frame);
        let commit = Some(ui.stage_pane(update, next, frame.repainted()));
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
                    let surface = surface.surface_id(dock, pane.item());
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
                    if ui.list.font_scope().namespace() == list.font_scope().namespace() {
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
pub(super) fn compose_dock<A: HostApp>(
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
