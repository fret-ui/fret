use super::{
    DriverTime, ExternalDriverLimits,
    observe::{self, DriverCaptureLease},
    offscreen::OffscreenRenderer,
    protocol::*,
    recording::{FrameSample, Frames},
};
use crate::{
    HostApp, HostCommand, HostSession, HostWindowId, SurfaceId,
    session::{
        HostedSurface,
        driver::{Driver, RedrawActions, drain_actions, suspend_surface},
    },
};
use DriverErrorCode as Error;
use accesskit::{Action, ActionData, ActionRequest, TreeId};
use fret_core::{
    InputEvent, InputOrigin, InputResponse, KeyCode, KeyStroke, PointerButton, PointerId,
    WakeDemand, WakeReason,
    input::{PointerPhase, RoutingEvent, RoutingReason, RoutingTraceEntry},
    layout::ViewportMetrics,
};
use fret_data::frame::SurfaceFrameInput;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use winit::event_loop::ActiveEventLoop;

#[derive(Debug, Default)]
struct ClockOwner(Arc<OnceLock<Instant>>);

impl Drop for ClockOwner {
    fn drop(&mut self) {
        self.0.get_or_init(Instant::now);
    }
}

/// Executes driver commands while retaining observations, virtual time and captures.
#[derive(Debug, Default)]
pub struct ExternalDriverExecutor {
    pub(super) limits: ExternalDriverLimits,
    leases: HashMap<SurfaceId, DriverCaptureLease>,
    epoch: u64,
    clock: ClockOwner,
    input_owner: Arc<()>,
    offscreen: OffscreenRenderer,
    frames: Frames,
    pub(super) closed: bool,
}

enum Host<'a, App> {
    Headless(&'a mut HostSession, &'a mut App),
    Live(&'a mut Driver<App>, &'a dyn ActiveEventLoop),
}

impl<App: HostApp> Host<'_, App> {
    fn parts(&mut self) -> (&mut HostSession, &mut App) {
        match self {
            Self::Headless(session, app) => (session, app),
            Self::Live(driver, _) => (&mut driver.session, &mut driver.app),
        }
    }

    fn target(&mut self, requested: Option<SurfaceId>) -> Result<SurfaceId, Error> {
        let (session, app) = self.parts();
        let surface = requested.unwrap_or_else(|| active(session));
        let (ui, _) = session
            .surfaces
            .get_mut(&surface)
            .ok_or(Error::MissingSurface)?;
        app.prepare_surface(surface, ui);
        Ok(surface)
    }

    fn admission(&mut self, surface: SurfaceId) -> Result<(HostWindowId, bool), Error> {
        let live = matches!(self, Self::Live(..));
        let session = self.parts().0;
        if session.exiting || session.surface_is_closing(surface) {
            return Err(Error::Closed);
        }
        if !live {
            if session.driver_denies_input(HostWindowId::PRIMARY) {
                return Err(Error::InputDenied);
            }
            let blocked = headless_modal(session).is_some_and(|owner| owner != surface);
            return Ok((HostWindowId::PRIMARY, blocked));
        }
        let window = session
            .window_for_surface(surface)
            .ok_or(Error::MissingSurface)?;
        if session.driver_denies_input(window) {
            return Err(Error::InputDenied);
        }
        Ok((window, session.modal_blocks_target(window, Some(surface))))
    }

    fn set_input_denied(
        &mut self,
        id: HostWindowId,
        denied: bool,
        owner: &Arc<()>,
    ) -> Result<Value, Error> {
        let live = matches!(self, Self::Live(..));
        let (session, _) = self.parts();
        let exists = if live {
            session
                .windows
                .get(&id)
                .is_some_and(|window| !window.retiring)
        } else {
            id == HostWindowId::PRIMARY
        };
        if !exists {
            return Err(Error::MissingSurface);
        }
        if !denied {
            session.driver_denied_windows.remove(&id);
        } else {
            if session.driver_denies_input(id) {
                session
                    .driver_denied_windows
                    .insert(id, Arc::downgrade(owner));
                return Ok(json!({"window":id.0,"input_denied":true}));
            }
            // Deliver sequence cancellation before applying the fence to subsequent input.
            if let Self::Live(driver, events) = self {
                driver.retire_driver_window_input(*events, id);
            }
            let mut surfaces: Vec<_> = if live {
                self.parts().0.window_surfaces(id)
            } else {
                self.parts().0.surfaces.keys().copied().collect()
            };
            surfaces.sort_unstable();
            for surface in surfaces {
                if let Some(ui) = self.parts().0.surface_mut(surface) {
                    ui.controls
                        .retire_keyboard_interactions(&mut ui.tree, ui.root);
                    ui.tree.retire_surface_keyboard_input(ui.root);
                    let _ = self.input(
                        surface,
                        InputEvent::PointerCancel {
                            id: PointerId::Mouse,
                        },
                        &mut DriverRoutingReceipt::default(),
                    );
                }
            }
            self.parts()
                .0
                .driver_denied_windows
                .insert(id, Arc::downgrade(owner));
        }
        Ok(json!({"window":id.0,"input_denied":denied}))
    }

    fn deliver_commands(&mut self, commands: Vec<HostCommand>) -> Result<(), Error> {
        match self {
            Self::Live(driver, events) => {
                driver.commands(*events, commands);
                Ok(())
            }
            Self::Headless(session, app) => headless_commands(session, *app, commands),
        }
    }

    fn frame(
        &mut self,
        surface: SurfaceId,
        ms: u64,
        owner: Option<&ClockOwner>,
        capture_limits: Option<ExternalDriverLimits>,
    ) -> Result<FrameSample, Error> {
        let (session, app) = self.parts();
        let window = session
            .window_for_surface(surface)
            .and_then(|id| session.windows.get_mut(&id));
        let (ui, _) = session
            .surfaces
            .get_mut(&surface)
            .ok_or(Error::MissingSurface)?;
        app.prepare_surface(surface, ui);
        rebase_clock(ui);
        let dt = Duration::from_millis(ms);
        let start = virtual_time(ui)?;
        let now = start.checked_add(dt).ok_or(Error::LimitExceeded)?;
        let seconds = dt.as_secs_f32();
        let input = if let Some(window) = window.as_deref() {
            if let Some(pane) = session
                .dock
                .as_ref()
                .and_then(|dock| dock.placement(surface))
                .or(window
                    .pane_placement
                    .filter(|_| window.active == Some(surface)))
            {
                window.pane_input(
                    pane,
                    ui,
                    seconds,
                    window.driver_capture_mapping(ui, &session.config),
                )
            } else {
                window.driver_frame_input(ui, seconds, &session.config)
            }
        } else {
            let viewport =
                ViewportMetrics::new([session.config.width as f32, session.config.height as f32]);
            SurfaceFrameInput::new(ui.root, viewport, 1.0, seconds)
        };
        let scale = input.scale_factor();
        let (width, height) = input.render_surface().logical_size();
        let mut frame = FrameSample {
            surface,
            size: [
                (width * scale).round() as u32,
                (height * scale).round() as u32,
            ],
            scale,
            clock_ns: 0,
            work: DriverWorkCounts::default(),
        };
        if let Some(limits) = capture_limits {
            frame.validate(limits)?;
        }
        let layouts = ui.tree.layout_pass_count();
        let shapes = session.text.shape_count();
        ui.tree.admit_anim_frame_requests(ui.root);
        if let Some(owner) = owner {
            ui.driver_time = Some(DriverTime {
                now,
                released: owner.0.clone(),
            });
            if let Some(window) = window.filter(|window| window.active == Some(surface)) {
                window.caret_clock.tick(ui, start);
                window.caret_clock.tick(ui, now);
                if ms > 0 {
                    window.request_redraw();
                }
            } else {
                ui.tree.tick_caret(seconds);
            }
        }
        ui.advance_shortcut_clock(now);
        let mut commands = Vec::new();
        let mut actions = RedrawActions {
            profiler: &mut session.profiler,
            services: (
                &mut session.clipboard,
                &mut session.on_action,
                &mut session.rendering.uploads,
            )
                .into(),
            commands: &mut commands,
        };
        #[cfg(feature = "devtools")]
        ui.inspector.clear_batches(&mut ui.tree, ui.root);
        let result = ui.with_redraw_epoch(|ui| {
            let clock = actions.admit(surface, ui, app, &mut session.text, input, now)?;
            ui.finish_app_frame(surface, input, clock, &mut session.text, app, None)
        });
        #[cfg(feature = "devtools")]
        if result.is_ok() {
            ui.inspector.complete_frame(None);
        } else {
            ui.inspector.abandon_frame();
        }
        frame.clock_ns = ui.tree.frame_monotonic_ns();
        frame.work.layout_passes = ui.tree.layout_pass_count().wrapping_sub(layouts);
        frame.work.text_shapes = session.text.shape_count().wrapping_sub(shapes);
        self.deliver_commands(commands)?;
        result.map_err(|_| Error::Frame)?;
        Ok(frame)
    }

    fn input(
        &mut self,
        surface: SurfaceId,
        mut event: InputEvent,
        routing: &mut DriverRoutingReceipt,
    ) -> Result<(), Error> {
        let (window, blocked) = self.admission(surface)?;
        if blocked {
            routing.blocked_by = Some(DriverInputBlock::Modal);
            match event {
                InputEvent::PointerUp { id, .. } => event = InputEvent::PointerCancel { id },
                InputEvent::KeyUp { .. } | InputEvent::PointerCancel { .. } => {}
                _ => return Err(Error::ModalBlocked),
            }
        }
        let (session, app) = self.parts();
        if let Some((ui, _)) = session.surfaces.get_mut(&surface) {
            app.prepare_surface(surface, ui);
        }
        let now = virtual_time(ui(self.parts().0, surface)?)?;
        let response = match self {
            Self::Live(driver, events) => driver.dispatch_surface_input_at(
                *events,
                window,
                surface,
                event.with_origin(InputOrigin::Programmatic),
                Default::default(),
                now,
            ),
            Self::Headless(session, app) => {
                let ui = session.surface_mut(surface).ok_or(Error::MissingSurface)?;
                ui.sample_control_clock(now);
                let seat = ui.tree.seat_for_input(&event, Default::default());
                let stamp = ui.tree.seat_stamp(seat);
                let target = crate::driver_core::InputTarget {
                    tree: &mut ui.tree,
                    store: &mut ui.store,
                    controls: &mut ui.controls,
                    root: ui.root,
                    active_touches: &mut ui.active_touches,
                };
                let input = crate::driver_core::DriverInput {
                    event: &event,
                    origin: InputOrigin::Programmatic,
                    scroll: None,
                    pointer: (None, None),
                };
                if blocked {
                    crate::driver_core::dispatch_cleanup(target, input, stamp)
                } else {
                    let response = crate::driver_core::dispatch_input(target, input, |_| None);
                    return headless_effects(session, *app, surface, Some(&event), response);
                }
            }
        };
        accepted(response)
    }

    fn perform(
        &mut self,
        surface: SurfaceId,
        lease: DriverCaptureLease,
        token: usize,
        action: DriverSemanticAction,
    ) -> Result<(), Error> {
        let (window, blocked) = self.admission(surface)?;
        if blocked {
            return Err(Error::ModalBlocked);
        }
        let target = lease.targets.get(token).ok_or(Error::StaleCapture)?;
        let (action, data) = match action {
            DriverSemanticAction::Invoke => (Action::Click, None),
            DriverSemanticAction::Focus => (Action::Focus, None),
            DriverSemanticAction::Expand => (Action::Expand, None),
            DriverSemanticAction::ScrollIntoView => (Action::ScrollIntoView, None),
            DriverSemanticAction::Select => match target.selectable {
                Some(true) => return Ok(()),
                Some(false) => (Action::Click, None),
                None => return Err(Error::ActionRejected),
            },
            DriverSemanticAction::SetValue(value) => (
                Action::SetValue,
                Some(match value {
                    DriverValue::Number(number) if number.is_finite() => {
                        ActionData::NumericValue(number)
                    }
                    DriverValue::Number(_) => return Err(Error::InvalidInput),
                    DriverValue::Text(text) => ActionData::Value(text.into_boxed_str()),
                }),
            ),
        };
        let request = ActionRequest {
            action,
            data,
            target_tree: TreeId::ROOT,
            target_node: target.address,
        };
        let (session, app) = self.parts();
        let (ui, _) = session
            .surfaces
            .get_mut(&surface)
            .ok_or(Error::MissingSurface)?;
        let now = virtual_time(ui)?;
        if !ui.accessibility_action_at(surface, app, &lease.bridge, request, now) {
            return Err(Error::ActionRejected);
        }
        match self {
            Self::Live(driver, events) => {
                accepted(driver.external_effects(*events, window, surface))
            }
            Self::Headless(session, app) => {
                headless_effects(session, *app, surface, None, InputResponse::default())
            }
        }
    }
}

fn accepted(response: InputResponse) -> Result<(), Error> {
    if response.suppressed {
        Err(Error::ActionRejected)
    } else {
        Ok(())
    }
}

fn headless_effects(
    session: &mut HostSession,
    app: &mut impl HostApp,
    surface: SurfaceId,
    event: Option<&InputEvent>,
    mut response: InputResponse,
) -> Result<(), Error> {
    let (ui, _) = session
        .surfaces
        .get_mut(&surface)
        .ok_or(Error::MissingSurface)?;
    let commands = drain_actions(
        app,
        (
            &mut session.clipboard,
            &mut session.on_action,
            &mut session.rendering.uploads,
        ),
        (HostWindowId::PRIMARY, surface),
        ui,
        event,
        &mut response,
        &mut session.text,
    );
    accepted(response)?;
    headless_commands(session, app, commands)
}

fn headless_commands(
    session: &mut HostSession,
    app: &mut impl HostApp,
    commands: Vec<HostCommand>,
) -> Result<(), Error> {
    let mut pending = VecDeque::from(commands);
    while let Some(command) = pending.pop_front() {
        match command {
            HostCommand::Show(surface) => {
                session
                    .prepare_show(app, surface)
                    .map_err(|_| Error::ActionRejected)?;
                session.headless_active = surface;
            }
            HostCommand::CloseTab(surface) => {
                if let Some(dock) = &session.dock
                    && let Some(item) = dock.bound_item(surface)
                    && dock.is_item_open(item)
                    && dock.dock.can_close_item(item).is_err()
                {
                    return Err(Error::ActionRejected);
                }
                let (_, lifecycle) = session
                    .surfaces
                    .get_mut(&surface)
                    .ok_or(Error::MissingSurface)?;
                *lifecycle = fret_core::behaviors::KeepLifecycle::Destroy;
                pending.extend(suspend_surface(
                    app,
                    (
                        &mut session.clipboard,
                        &mut session.on_action,
                        &mut session.rendering.uploads,
                    ),
                    &mut session.surfaces,
                    (HostWindowId::PRIMARY, surface),
                    &mut session.text,
                ));
                if session.headless_active == surface {
                    if let Some(next) = session.surfaces.keys().copied().min() {
                        session.headless_active = next;
                    } else {
                        session.exiting = true;
                    }
                }
            }
            HostCommand::Redraw(surface) => {
                let ui = session.surface_mut(surface).ok_or(Error::MissingSurface)?;
                ui.pane.redraw();
                ui.tree.request_anim_frame(ui.root);
            }
            HostCommand::FlushSemantics(surface) => {
                let (ui, _) = session
                    .surfaces
                    .get_mut(&surface)
                    .ok_or(Error::MissingSurface)?;
                let now = virtual_time(ui)?;
                let input = SurfaceFrameInput::new(
                    ui.root,
                    ViewportMetrics::new([
                        session.config.width as f32,
                        session.config.height as f32,
                    ]),
                    1.0,
                    0.0,
                );
                ui.step_with_app_at(surface, input, now, &mut session.text, app)
                    .map_err(|_| Error::ActionRejected)?;
            }
            HostCommand::Exit => {
                session.exiting = true;
                break;
            }
            _ => return Err(Error::UnsupportedCommand),
        }
    }
    Ok(())
}

fn rebase_clock(ui: &mut HostedSurface) {
    if let Some(driver) = &ui.driver_time
        && let Some(released) = driver.released.get()
        && let Some(epoch) = released.checked_sub(ui.clock.elapsed(driver.now))
    {
        ui.clock = crate::driver_core::SurfaceClock::new(epoch);
        ui.driver_time = None;
    }
}

fn ui(session: &HostSession, surface: SurfaceId) -> Result<&HostedSurface, Error> {
    session
        .surfaces
        .get(&surface)
        .map(|(ui, _)| ui.as_ref())
        .ok_or(Error::MissingSurface)
}

fn virtual_time(ui: &HostedSurface) -> Result<Instant, Error> {
    ui.driver_time
        .as_ref()
        .filter(|driver| driver.active())
        .map(|driver| driver.now)
        .or_else(|| {
            ui.clock
                .instant_at(Duration::from_nanos(ui.tree.frame_monotonic_ns()))
        })
        .ok_or(Error::LimitExceeded)
}

fn active(session: &HostSession) -> SurfaceId {
    session
        .windows
        .get(&HostWindowId::PRIMARY)
        .and_then(|window| window.active)
        .unwrap_or(session.headless_active)
}

fn headless_modal(session: &HostSession) -> Option<SurfaceId> {
    session
        .surfaces
        .iter()
        .filter_map(|(&id, (ui, _))| {
            let modal = ui.tree.active_modal_for(ui.root, ui.root)?;
            Some((ui.tree.layer_open_generation(modal.root)?, id))
        })
        .max()
        .map(|(_, id)| id)
}

fn list(session: &mut HostSession) -> Value {
    let mut windows: Vec<_> = session.windows.keys().map(|id| id.0).collect();
    windows.sort_unstable();
    let mut surfaces: Vec<_> = session.surfaces.keys().map(|id| id.0).collect();
    surfaces.sort_unstable();
    let modal = if windows.is_empty() {
        headless_modal(session).map(|surface| json!({"surface":surface.0}))
    } else {
        session
            .modal_input_lock()
            .map(|lock| json!({"window":lock.window.0,"surface":lock.pane.map(|id|id.0)}))
    };
    let mut input_denied: Vec<_> = session
        .driver_denied_windows
        .keys()
        .filter(|&&id| session.driver_denies_input(id))
        .map(|id| id.0)
        .collect();
    input_denied.sort_unstable();
    json!({"windows":windows,"surfaces":surfaces,"active_surface":active(session).0,"modal_lock":modal,"input_denied_windows":input_denied})
}

fn motion(ui: &HostedSurface) -> (bool, Vec<String>) {
    let now = ui.tree.frame_monotonic_ns();
    let mut reasons = Vec::new();
    let mut settled = ui
        .controls
        .surface_timer_wake_demand(&ui.tree, ui.root, now)
        .demand
        == WakeDemand::Parked
        && ui.tree.key_chord_deadline().is_none()
        && !ui.store.has_pending_publication(&ui.tree)
        && ui.published_actions.is_empty();
    if let Some(snapshot) = ui.tree.surface_wake_snapshot(ui.root, now) {
        for source in snapshot.sources {
            settled &= source.reason == WakeReason::Caret || source.demand == WakeDemand::Parked;
            reasons.push(source.reason);
        }
        for lease in snapshot.leases {
            settled &= lease.lease.demand == WakeDemand::Parked;
            reasons.push(lease.lease.reason);
        }
        reasons.sort_unstable();
        reasons.dedup();
    }
    (
        settled,
        reasons
            .into_iter()
            .map(|reason| format!("{reason:?}"))
            .collect(),
    )
}

impl ExternalDriverExecutor {
    /// Create an executor with budgets capped by protocol limits.
    pub fn with_limits(limits: ExternalDriverLimits) -> Self {
        Self {
            limits: ExternalDriverLimits::default().tighten(limits),
            ..Self::default()
        }
    }

    /// Run a request without an application callback handler.
    pub fn execute_headless(
        &mut self,
        session: &mut HostSession,
        request: DriverRequest,
    ) -> DriverResponse {
        self.execute_headless_with_app(session, &mut (), request)
    }

    /// Run a headless request and dispatch application callbacks.
    pub fn execute_headless_with_app(
        &mut self,
        session: &mut HostSession,
        app: &mut impl HostApp,
        request: DriverRequest,
    ) -> DriverResponse {
        self.execute(&mut Host::Headless(session, app), request)
    }

    /// Rebase surfaces using this executor's virtual clock to host time.
    pub fn release_clock(&mut self, session: &mut HostSession) {
        let owner = std::mem::take(&mut self.clock);
        let released = *owner.0.get_or_init(Instant::now);
        for (&surface, (ui, _)) in &mut session.surfaces {
            if ui
                .driver_time
                .as_ref()
                .is_some_and(|driver| Arc::ptr_eq(&driver.released, &owner.0))
            {
                rebase_clock(ui);
                for window in session
                    .windows
                    .values_mut()
                    .filter(|window| window.active == Some(surface))
                {
                    window.caret_clock.tick(ui, released);
                    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
                    {
                        window.frame = Some(released);
                    }
                    window.request_redraw();
                }
            }
        }
    }

    pub(super) fn release_input_denial(&mut self, session: &mut HostSession) {
        let input_owner = Arc::downgrade(&self.input_owner);
        session
            .driver_denied_windows
            .retain(|_, owner| !owner.ptr_eq(&input_owner));
    }

    pub(in crate::session) fn execute_live<App: HostApp>(
        &mut self,
        driver: &mut Driver<App>,
        events: &dyn ActiveEventLoop,
        request: DriverRequest,
    ) -> DriverResponse {
        self.execute(&mut Host::Live(driver, events), request)
    }

    fn execute(
        &mut self,
        host: &mut Host<'_, impl HostApp>,
        request: DriverRequest,
    ) -> DriverResponse {
        let id = request.id;
        if request.version != PROTOCOL_VERSION {
            return DriverResponse::failure(id, Error::UnsupportedVersion);
        }
        if self.closed {
            return DriverResponse::failure(id, Error::Closed);
        }
        self.leases
            .retain(|surface, _| host.parts().0.surfaces.contains_key(surface));
        let mut response = DriverResponse {
            id,
            ..DriverResponse::default()
        };
        match self.run(host, request.command, &mut response) {
            Ok(result) => response.result = Some(result),
            Err(error) => {
                if let Some(routing) = &mut response.routing {
                    routing.blocked_by = match error {
                        Error::InputDenied => Some(DriverInputBlock::InputDenied),
                        Error::ModalBlocked => Some(DriverInputBlock::Modal),
                        _ => routing.blocked_by,
                    };
                }
                response.error = Some(error);
            }
        }
        response
    }

    fn lease_routing(
        &self,
        session: &HostSession,
        surface: SurfaceId,
        capture_id: u64,
        point: Option<[f32; 2]>,
    ) -> Result<DriverRoutingReceipt, Error> {
        if let Some(lease) = self
            .leases
            .get(&surface)
            .filter(|lease| lease.id == capture_id)
        {
            return Ok(lease.routing(ui(session, surface)?, point));
        }
        Ok(DriverRoutingReceipt::default())
    }

    fn claim(
        &mut self,
        session: &HostSession,
        surface: SurfaceId,
        id: u64,
    ) -> Result<DriverCaptureLease, Error> {
        if self.leases.get(&surface).is_none_or(|lease| lease.id != id) {
            return Err(Error::StaleCapture);
        }
        let lease = self.leases.remove(&surface).ok_or(Error::StaleCapture)?;
        if !lease.valid(ui(session, surface)?) {
            return Err(Error::StaleCapture);
        }
        Ok(lease)
    }

    fn run(
        &mut self,
        host: &mut Host<'_, impl HostApp>,
        command: DriverCommand,
        response: &mut DriverResponse,
    ) -> Result<Value, Error> {
        use DriverCommand::*;
        match command {
            Ping | Hello => Ok(
                json!({"version":PROTOCOL_VERSION,"capabilities":["list_surfaces","observe","query","dispatch_input","perform_action","advance","settle","shutdown","set_input_denied","capture_frame","record_start","record_stop","record_dump","read_frame"]}),
            ),
            ListSurfaces => Ok(list(host.parts().0)),
            Observe { surface } => self.observe(host, surface, None, &mut response.work),
            Query { surface, selector } => {
                self.observe(host, surface, Some(&selector), &mut response.work)
            }
            DispatchInput {
                capture_id,
                surface,
                input,
            } => self.dispatch_input(host, surface, capture_id, input, response),
            PerformAction {
                capture_id,
                element_token,
                surface,
                action,
            } => {
                let routing = response.routing.insert(DriverRoutingReceipt::default());
                let surface = host.target(surface)?;
                *routing = self.lease_routing(host.parts().0, surface, capture_id, None)?;
                let lease = self.claim(host.parts().0, surface, capture_id)?;
                let before = work_counts(host.parts().0, surface, DriverWorkCounts::default());
                let outcome = host.perform(surface, lease, element_token, action);
                response.work = Some(work_counts(host.parts().0, surface, before));
                outcome?;
                Ok(json!({"performed":true}))
            }
            Advance { ms, surface } => {
                if ms > self.limits.advance_ms {
                    return Err(Error::LimitExceeded);
                }
                self.advance(host, surface, ms, 0, 0, &mut response.work)
            }
            Settle {
                surface,
                max_steps,
                step_ms,
            } => {
                let steps = max_steps.unwrap_or(self.limits.settle_steps);
                let step = step_ms.unwrap_or(16.min(self.limits.advance_ms));
                if steps > self.limits.settle_steps || step > self.limits.advance_ms {
                    return Err(Error::LimitExceeded);
                }
                self.advance(host, surface, 0, steps, step, &mut response.work)
            }
            SetInputDenied { window, denied } => {
                host.set_input_denied(HostWindowId(window), denied, &self.input_owner)
            }
            CaptureFrame { surface, format } => {
                let surface = host.target(surface)?;
                self.leases.remove(&surface);
                let mut frame = host.frame(surface, 0, None, Some(self.limits))?;
                let rgba = self.render_frame(host.parts().0, &mut frame)?;
                response.work = Some(frame.work);
                self.frames.capture(frame, format, rgba, self.limits)
            }
            RecordStart {
                surface,
                capacity,
                format,
            } => {
                let surface = host.target(surface)?;
                self.frames.start(surface, format, capacity, self.limits)
            }
            RecordStop => Ok(self.frames.stop()),
            RecordDump => Ok(self.frames.dump()),
            ReadFrame { frame_id, offset } => {
                self.frames
                    .read(frame_id, offset, self.limits.message_bytes)
            }
            Shutdown => {
                self.release_input_denial(host.parts().0);
                self.release_clock(host.parts().0);
                self.closed = true;
                Ok(json!({"shutdown":true}))
            }
        }
    }

    fn dispatch_input(
        &mut self,
        host: &mut Host<'_, impl HostApp>,
        requested: Option<SurfaceId>,
        capture_id: u64,
        input: DriverInput,
        response: &mut DriverResponse,
    ) -> Result<Value, Error> {
        let routing = response.routing.insert(DriverRoutingReceipt::default());
        let surface = host.target(requested)?;
        let session = host.parts().0;
        *routing = self.lease_routing(session, surface, capture_id, input.point())?;
        self.claim(session, surface, capture_id)?;
        let (first, second) = input.events()?;
        let before = work_counts(session, surface, DriverWorkCounts::default());
        let ui = session.surface_mut(surface).ok_or(Error::MissingSurface)?;
        let trace = ui.tree.subscribe_routing_trace(ui.root, ui.root);
        let dispatch = host
            .input(surface, first, routing)
            .and_then(|()| second.map_or(Ok(()), |event| host.input(surface, event, routing)));
        response.work = Some(work_counts(host.parts().0, surface, before));
        routing.blocked_by = routing
            .blocked_by
            .or_else(|| trace.drain().iter().find_map(routing_block));
        if routing.clipped_target
            && routing
                .blocked_by
                .is_none_or(|block| block == DriverInputBlock::HitNone)
        {
            routing.blocked_by = Some(DriverInputBlock::Clip);
        }
        dispatch?;
        Ok(json!({"dispatched":true}))
    }

    fn render_frame(
        &mut self,
        session: &mut HostSession,
        frame: &mut FrameSample,
    ) -> Result<Vec<u8>, Error> {
        let (rgba, atlas_uploads) =
            self.offscreen
                .render(session, frame.surface, frame.size, frame.scale)?;
        frame.work.atlas_uploads = u64::from(atlas_uploads);
        Ok(rgba)
    }

    fn advance_frame(
        &mut self,
        host: &mut Host<'_, impl HostApp>,
        surface: SurfaceId,
        ms: u64,
    ) -> Result<DriverWorkCounts, Error> {
        let format = self.frames.format_for(surface);
        let mut frame = host.frame(surface, ms, Some(&self.clock), format.map(|_| self.limits))?;
        if let Some(format) = format {
            let rgba = self.render_frame(host.parts().0, &mut frame)?;
            let work = frame.work;
            self.frames.record(frame, format, rgba, self.limits)?;
            return Ok(work);
        }
        Ok(frame.work)
    }

    fn advance(
        &mut self,
        host: &mut Host<'_, impl HostApp>,
        surface: Option<SurfaceId>,
        ms: u64,
        budget: u32,
        step: u64,
        work: &mut Option<DriverWorkCounts>,
    ) -> Result<Value, Error> {
        let surface = host.target(surface)?;
        self.leases.remove(&surface);
        *work = Some(self.advance_frame(host, surface, ms)?);
        let mut steps = 0;
        loop {
            let ui = ui(host.parts().0, surface)?;
            let (settled, reasons) = motion(ui);
            if settled || steps == budget {
                return Ok(
                    json!({"surface":surface.0,"settled":settled,"wake_reasons":reasons,"steps":steps,"clock_ns":ui.tree.frame_monotonic_ns()}),
                );
            }
            *work = Some(self.advance_frame(host, surface, step)?);
            steps += 1;
        }
    }

    fn observe(
        &mut self,
        host: &mut Host<'_, impl HostApp>,
        surface: Option<SurfaceId>,
        selector: Option<&str>,
        work: &mut Option<DriverWorkCounts>,
    ) -> Result<Value, Error> {
        let surface = host.target(surface)?;
        self.leases.remove(&surface);
        let frame = host.frame(surface, 0, None, None)?;
        *work = Some(frame.work);
        let session = host.parts().0;
        let (ui, _) = session
            .surfaces
            .get(&surface)
            .ok_or(Error::MissingSurface)?;
        self.epoch = self.epoch.checked_add(1).ok_or(Error::LimitExceeded)?;
        static NEXT_CAPTURE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        use std::sync::atomic::Ordering::Relaxed;
        let capture_id = NEXT_CAPTURE
            .try_update(Relaxed, Relaxed, |id| id.checked_add(1))
            .map_err(|_| Error::LimitExceeded)?;
        let mut snapshot = observe::capture(ui, &mut session.text, frame.scale, capture_id)?;
        let (settled, reasons) = motion(ui);
        let mut result = json!({
            "capture_id": capture_id,
            "epoch": self.epoch,
            "surface": surface.0,
            "focused": snapshot.focused,
            "settled": settled,
            "wake_reasons": reasons
        });
        if let Some(selector) = selector {
            let token = snapshot.query(selector)?;
            snapshot.lease.queried = Some(token);
            result["element_token"] = json!(token);
            result["element"] = json!(snapshot.elements[token]);
        } else {
            result["elements"] = json!(snapshot.elements);
        }
        self.leases.insert(surface, snapshot.lease);
        Ok(result)
    }
}

fn routing_block(entry: &RoutingTraceEntry) -> Option<DriverInputBlock> {
    let block = match entry.reason {
        RoutingReason::ModalTrap => DriverInputBlock::FocusTrap,
        RoutingReason::Ineligible => DriverInputBlock::Disabled,
        RoutingReason::Capture => DriverInputBlock::Capture,
        RoutingReason::OverlayBoundary => DriverInputBlock::Overlay,
        RoutingReason::PointerFilter => DriverInputBlock::PointerFilter,
        RoutingReason::WindowInactive => DriverInputBlock::WindowInactive,
        _ if entry.event == RoutingEvent::Pointer
            && entry.gesture_owner.is_some()
            && entry.gesture_owner != entry.hit_target =>
        {
            DriverInputBlock::Capture
        }
        RoutingReason::NoTarget if entry.final_target.is_none() => DriverInputBlock::HitNone,
        _ => return None,
    };
    Some(block)
}

fn work_counts(
    session: &HostSession,
    surface: SurfaceId,
    before: DriverWorkCounts,
) -> DriverWorkCounts {
    DriverWorkCounts {
        layout_passes: session.surfaces.get(&surface).map_or(0, |(ui, _)| {
            ui.tree
                .layout_pass_count()
                .wrapping_sub(before.layout_passes)
        }),
        text_shapes: session.text.shape_count().wrapping_sub(before.text_shapes),
        atlas_uploads: 0,
    }
}

impl DriverInput {
    fn point(&self) -> Option<[f32; 2]> {
        match *self {
            Self::PointerDown { point }
            | Self::PointerUp { point }
            | Self::Click { point }
            | Self::PointerMove { point, .. }
            | Self::Scroll { point, .. } => Some(point),
            _ => None,
        }
    }

    fn events(self) -> Result<(InputEvent, Option<InputEvent>), Error> {
        let finite = |pair: &[f32; 2]| pair.iter().all(|number| number.is_finite());
        let valid = match &self {
            Self::PointerDown { point } | Self::PointerUp { point } | Self::Click { point } => {
                finite(point)
            }
            Self::PointerMove { point, delta } | Self::Scroll { point, delta } => {
                finite(point) && finite(delta)
            }
            Self::PointerCancel | Self::KeyDown { .. } | Self::KeyUp { .. } | Self::Text { .. } => {
                true
            }
        };
        if !valid {
            return Err(Error::InvalidInput);
        }
        let pointer = |phase: PointerPhase, point: [f32; 2]| phase.at(PointerId::Mouse, point);
        let down = PointerPhase::Down(PointerButton::Primary);
        let up = PointerPhase::Up(PointerButton::Primary);
        let stroke = |key: String| {
            let code = KeyCode::from_name(&key)
                .or_else(|| (key.chars().count() == 1).then(|| KeyCode::Character(key.into())))
                .ok_or(Error::InvalidInput)?;
            Ok::<_, Error>(KeyStroke::logical(code, Default::default()))
        };
        let first = match self {
            Self::Click { point } => return Ok((pointer(down, point), Some(pointer(up, point)))),
            Self::PointerDown { point } => pointer(down, point),
            Self::PointerUp { point } => pointer(up, point),
            Self::PointerCancel => InputEvent::PointerCancel {
                id: PointerId::Mouse,
            },
            Self::PointerMove { point, delta } => pointer(PointerPhase::Move(delta), point),
            Self::Scroll { point, delta } => {
                pointer(PointerPhase::Wheel(delta, Default::default()), point)
            }
            Self::KeyDown { key, repeat } => InputEvent::KeyDown {
                stroke: stroke(key)?,
                repeat,
            },
            Self::KeyUp { key } => InputEvent::KeyUp {
                stroke: stroke(key)?,
            },
            Self::Text { text } => InputEvent::TextCommit(text.into()),
        };
        Ok((first, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HostConfig, session::HostedSurface};
    use fret_base::BaseRuntime;
    use fret_core::{NodeKind, NodeStyle, UiTree};
    use fret_data::DataStore;

    #[test]
    fn headless_close_tab_cannot_destroy_a_pinned_surface() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let surface = HostedSurface::new(tree, DataStore::new(), BaseRuntime::default(), root);
        let mut session = HostSession::new(HostConfig::default(), surface);
        let item = dockspace::ItemId::try_new(SurfaceId::ROOT.0).unwrap();
        session
            .set_dockspace(dockspace::DockLayout::single(
                dockspace::DockNode::tabs([item]).with_pinned_count(1),
            ))
            .unwrap();
        let commands = vec![HostCommand::CloseTab(SurfaceId::ROOT)];
        assert!(matches!(
            headless_commands(&mut session, &mut (), commands),
            Err(Error::ActionRejected)
        ));
        assert!(session.surface(SurfaceId::ROOT).is_some());
        assert!(!session.exiting);
    }

    #[test]
    fn capture_frame_does_not_install_driver_virtual_clock() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.node_mut(root)
            .unwrap()
            .set_bounds(fret_render::Rect::new(0.0, 0.0, 64.0, 64.0))
            .unwrap();
        let surface = HostedSurface::new(tree, DataStore::new(), BaseRuntime::default(), root);
        let mut session = HostSession::new(HostConfig::default(), surface);
        let mut driver = ExternalDriverExecutor::default();

        let response = driver.execute_headless(
            &mut session,
            DriverRequest::new(DriverCommand::CaptureFrame {
                surface: None,
                format: super::super::DriverFrameFormat::Png,
            }),
        );
        assert_eq!(response.error, None, "{response:?}");
        assert!(
            session
                .surface(SurfaceId::ROOT)
                .unwrap()
                .driver_time
                .is_none(),
            "one-shot capture_frame must not hijack live window time"
        );

        let advanced = driver.execute_headless(
            &mut session,
            DriverRequest::new(DriverCommand::Advance {
                ms: 16,
                surface: None,
            }),
        );
        assert_eq!(advanced.error, None, "{advanced:?}");
        assert!(
            session
                .surface(SurfaceId::ROOT)
                .unwrap()
                .driver_time
                .is_some(),
            "explicit advance installs the driver clock"
        );
    }
}
