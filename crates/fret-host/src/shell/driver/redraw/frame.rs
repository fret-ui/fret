//! Action admission, frame clocks, layout and backend selection.

use super::*;

// Only installed for a traced redraw. Preserve the application's profiler and
// accumulate both texture synchronization and draw preparation spans.
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
struct StartupProfiler {
    trace: std::sync::Arc<crate::session::StartupTrace>,
    delegate: std::sync::Arc<std::sync::Mutex<Option<Box<dyn ProfilerSink>>>>,
    stack: Vec<Instant>,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
impl ProfilerSink for StartupProfiler {
    fn enter(&mut self, span: ProfileSpan) {
        if let Some(sink) = self.delegate.lock().unwrap().as_mut() {
            sink.enter(span);
        }
        self.stack.push(Instant::now());
    }

    fn exit(&mut self, span: ProfileSpan) {
        if let Some(start) = self.stack.pop() {
            let elapsed = start.elapsed();
            match span {
                ProfileSpan::Layout => self.trace.phases().layout += elapsed,
                ProfileSpan::Prepare => self.trace.phases().prepare += elapsed,
                _ => {}
            }
        }
        if let Some(sink) = self.delegate.lock().unwrap().as_mut() {
            sink.exit(span);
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

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) fn sample_frame_clock(previous: &mut Option<Instant>, now: Instant) -> (Instant, f32) {
    let clock = crate::driver_core::sequential_frame_clock(previous, now);
    (clock.real, clock.sim_delta.as_secs_f32())
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) fn layout_for_redraw(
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
pub(super) fn finish_surface_frame(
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
pub(super) fn begin_window_frame(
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
    // A new paint identity requires extraction. Finish settles geometry and
    // container feedback once, after the application has prepared its resources.
    if input.force_extract {
        window.invalidate_popout();
    }
    Ok((input, clock))
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) fn step_window_frame(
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
pub(super) fn step_surface_frame(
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

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) fn redraw_after_frame(
    ui: &mut HostedSurface,
    policy: RedrawPolicy,
    frame: SurfaceFrameResult,
) -> bool {
    let requested = ui.tree.take_anim_frame_request();
    requested
        || policy == RedrawPolicy::Continuous
        || frame.motion_busy()
        || ui.tree.has_active_animations()
        || ui.wake_demand(0).demand() == WakeDemand::ContinuousFrame
}

impl<A: HostApp> Driver<A> {
    #[cfg(not(any(feature = "backend-cpu", feature = "backend-wgpu")))]
    pub(in crate::session::driver) fn redraw(
        &mut self,
        _event_loop: &dyn ActiveEventLoop,
        _id: HostWindowId,
    ) -> Result<(), HostError> {
        Err(HostError::BackendUnavailable)
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(in crate::session::driver) fn redraw(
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
        let delegate = self.session.driver.startup.as_ref().map(|trace| {
            let delegate = std::sync::Arc::new(std::sync::Mutex::new(self.session.profiler.take()));
            self.session.profiler = Some(Box::new(StartupProfiler {
                trace: trace.clone(),
                delegate: delegate.clone(),
                stack: Vec::new(),
            }));
            delegate
        });
        let result =
            self.redraw_admitted(event_loop, id, (software, admitted_surface), &mut commands);
        if let Some(delegate) = delegate {
            self.session.profiler = delegate.lock().unwrap().take();
        }
        if let Some((ui, _)) = admitted_surface.and_then(|id| self.session.surfaces.get_mut(&id)) {
            ui.close_frame_epoch();
            #[cfg(feature = "devtools")]
            ui.inspector.abandon_frame();
        }
        self.commands(event_loop, commands);
        let blocked = self.session.ime_blocked(id);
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
                window.cancel_ime_session(ui);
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
        let host = &mut self.session;
        #[cfg(feature = "devtools")]
        let captures_perf = if id == HostWindowId::PRIMARY && host.dock.is_some() {
            host.surfaces
                .values()
                .any(|(ui, _)| ui.inspector.captures_perf())
        } else {
            surface
                .and_then(|surface| host.surfaces.get(&surface))
                .is_some_and(|(ui, _)| ui.inspector.captures_perf())
        };
        let Some(window) = live_window(&mut host.windows, id) else {
            return Ok(());
        };
        #[cfg(feature = "devtools")]
        let latency = captures_perf.then(|| {
            let started = Instant::now();
            FrameLatency {
                started,
                budget: window.update_refresh(started),
            }
        });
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
}
