use super::{
    ExternalDriverLimits,
    observe::{self, DriverCaptureLease},
    protocol::*,
};
use crate::{
    HostApp, HostSession, HostWindowId, SurfaceId,
    session::{
        HostedSurface,
        driver::{Driver, drain_actions},
    },
};
use DriverErrorCode as Error;
use accesskit::{Action, ActionData, ActionRequest, TreeId};
use fret_core::{
    InputEvent, InputOrigin, InputResponse, KeyCode, KeyStroke, PointerButton, PointerId,
    WakeDemand, input::PointerPhase, layout::ViewportMetrics,
};
use fret_data::frame::SurfaceFrameInput;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use winit::event_loop::ActiveEventLoop;

#[derive(Debug, Default)]
pub struct ExternalDriverExecutor {
    pub(super) limits: ExternalDriverLimits,
    leases: HashMap<SurfaceId, DriverCaptureLease>,
    epoch: u64,
    pub(super) closed: bool,
}

enum Host<'a, App> {
    Headless(&'a mut HostSession, App),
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
        let session = self.parts().0;
        let surface = requested.unwrap_or_else(|| active(session));
        session
            .surfaces
            .contains_key(&surface)
            .then_some(surface)
            .ok_or(Error::MissingSurface)
    }

    fn admit(&mut self, surface: SurfaceId) -> Result<HostWindowId, Error> {
        let live = matches!(self, Self::Live(..));
        let session = self.parts().0;
        if session.exiting || session.surface_is_closing(surface) {
            return Err(Error::Closed);
        }
        if !live {
            if headless_modal(session).is_some_and(|owner| owner != surface) {
                return Err(Error::ModalBlocked);
            }
            return Ok(HostWindowId::PRIMARY);
        }
        let window = session
            .window_for_surface(surface)
            .ok_or(Error::MissingSurface)?;
        if session.modal_blocks_target(window, Some(surface)) {
            return Err(Error::ModalBlocked);
        }
        Ok(window)
    }

    fn frame(&mut self, surface: SurfaceId, ms: u64) -> Result<f32, Error> {
        let (session, app) = self.parts();
        let window = session
            .window_for_surface(surface)
            .and_then(|id| session.windows.get(&id));
        let (ui, _) = session
            .surfaces
            .get_mut(&surface)
            .ok_or(Error::MissingSurface)?;
        let dt = Duration::from_millis(ms);
        let now = virtual_time(ui)?
            .checked_add(dt)
            .ok_or(Error::LimitExceeded)?;
        let seconds = dt.as_secs_f32();
        let input = if let Some(window) = window {
            if let Some(pane) = session
                .dock
                .as_ref()
                .and_then(|dock| dock.placement(surface))
                .or(window
                    .pane_placement
                    .filter(|_| window.active == Some(surface)))
            {
                window.pane_input(pane, ui, seconds, window.input_mapping())
            } else {
                window.frame_input(ui, seconds)
            }
        } else {
            let viewport =
                ViewportMetrics::new([session.config.width as f32, session.config.height as f32]);
            SurfaceFrameInput::new(ui.root, viewport, 1.0, seconds)
        };
        ui.driver_time = Some(now);
        ui.advance_shortcut_clock(now);
        ui.step_with_app_at(surface, input, now, &mut session.text, app)
            .map_err(|_| Error::Frame)?;
        if ms > 0
            && let Some(window) = window
        {
            window.request_redraw();
        }
        Ok(input.scale_factor())
    }

    fn input(&mut self, surface: SurfaceId, event: InputEvent) -> Result<(), Error> {
        let window = self.admit(surface)?;
        let now = virtual_time(ui(self.parts().0, surface)?)?;
        match self {
            Self::Live(driver, events) => {
                let response = driver.dispatch_surface_input_at(
                    *events,
                    window,
                    surface,
                    event.with_origin(InputOrigin::Programmatic),
                    Default::default(),
                    now,
                );
                if response.suppressed {
                    return Err(Error::ActionRejected);
                }
            }
            Self::Headless(session, app) => {
                let (ui, _) = session
                    .surfaces
                    .get_mut(&surface)
                    .ok_or(Error::MissingSurface)?;
                ui.sample_control_clock(now);
                let mut response = crate::driver_core::dispatch_input(
                    crate::driver_core::InputTarget {
                        tree: &mut ui.tree,
                        store: &mut ui.store,
                        controls: &mut ui.controls,
                        root: ui.root,
                        active_touches: &mut ui.active_touches,
                    },
                    crate::driver_core::DriverInput {
                        event: &event,
                        origin: InputOrigin::Programmatic,
                        scroll: None,
                        pointer: (None, None),
                    },
                    |_| None,
                );
                let _ = drain_actions(
                    app,
                    (
                        &mut session.clipboard,
                        &mut session.on_action,
                        &mut session.rendering.uploads,
                    ),
                    (window, surface),
                    ui,
                    Some(&event),
                    &mut response,
                    &mut session.text,
                );
                if response.suppressed {
                    return Err(Error::ActionRejected);
                }
            }
        }
        Ok(())
    }

    fn perform(
        &mut self,
        surface: SurfaceId,
        lease: DriverCaptureLease,
        token: usize,
        action: DriverSemanticAction,
    ) -> Result<(), Error> {
        let window = self.admit(surface)?;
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
            Self::Live(driver, events) => driver.external_effects(*events, window, surface),
            Self::Headless(session, app) => {
                let (ui, _) = session
                    .surfaces
                    .get_mut(&surface)
                    .ok_or(Error::MissingSurface)?;
                let _ = drain_actions(
                    app,
                    (
                        &mut session.clipboard,
                        &mut session.on_action,
                        &mut session.rendering.uploads,
                    ),
                    (window, surface),
                    ui,
                    None,
                    &mut InputResponse::default(),
                    &mut session.text,
                );
            }
        }
        Ok(())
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
        .unwrap_or(SurfaceId::ROOT)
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
    json!({"windows":windows,"surfaces":surfaces,"active_surface":active(session).0,"modal_lock":modal})
}

fn motion(ui: &HostedSurface) -> (bool, Vec<String>) {
    let now = ui.tree.frame_monotonic_ns();
    let mut reasons = Vec::new();
    if let Some(snapshot) = ui.tree.surface_wake_snapshot(ui.root, now) {
        reasons.extend(snapshot.sources.into_iter().map(|source| source.reason));
        reasons.extend(snapshot.leases.into_iter().map(|lease| lease.lease.reason));
        reasons.sort_unstable();
        reasons.dedup();
    }
    (
        ui.wake_demand(now).demand == WakeDemand::Parked,
        reasons
            .into_iter()
            .map(|reason| format!("{reason:?}"))
            .collect(),
    )
}

impl ExternalDriverExecutor {
    pub fn with_limits(limits: ExternalDriverLimits) -> Self {
        Self {
            limits: ExternalDriverLimits::default().tighten(limits),
            ..Self::default()
        }
    }

    pub fn execute_headless(
        &mut self,
        session: &mut HostSession,
        request: DriverRequest,
    ) -> DriverResponse {
        self.execute(&mut Host::Headless(session, ()), request)
    }

    pub(super) fn execute_live<App: HostApp>(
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
        match self.run(host, request.command) {
            Ok(result) => DriverResponse {
                id,
                result: Some(result),
                ..DriverResponse::default()
            },
            Err(error) => DriverResponse::failure(id, error),
        }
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
    ) -> Result<Value, Error> {
        use DriverCommand::*;
        match command {
            Ping | Hello => Ok(
                json!({"version":PROTOCOL_VERSION,"capabilities":["list_surfaces","observe","query","dispatch_input","perform_action","advance","settle","shutdown"]}),
            ),
            ListSurfaces => Ok(list(host.parts().0)),
            Observe { surface } => self.observe(host, surface, None),
            Query { surface, selector } => self.observe(host, surface, Some(&selector)),
            DispatchInput {
                capture_id,
                surface,
                input,
            } => {
                let surface = host.target(surface)?;
                self.claim(host.parts().0, surface, capture_id)?;
                let (first, second) = input.events()?;
                host.input(surface, first)?;
                if let Some(second) = second {
                    host.input(surface, second)?;
                }
                Ok(json!({"dispatched":true}))
            }
            PerformAction {
                capture_id,
                element_token,
                surface,
                action,
            } => {
                let surface = host.target(surface)?;
                let lease = self.claim(host.parts().0, surface, capture_id)?;
                host.perform(surface, lease, element_token, action)?;
                Ok(json!({"performed":true}))
            }
            Advance { ms, surface } => {
                if ms > self.limits.advance_ms {
                    return Err(Error::LimitExceeded);
                }
                self.advance(host, surface, ms, 0, 0)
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
                self.advance(host, surface, 0, steps, step)
            }
            Shutdown => {
                self.closed = true;
                Ok(json!({"shutdown":true}))
            }
        }
    }

    fn advance(
        &mut self,
        host: &mut Host<'_, impl HostApp>,
        surface: Option<SurfaceId>,
        ms: u64,
        budget: u32,
        step: u64,
    ) -> Result<Value, Error> {
        let surface = host.target(surface)?;
        self.leases.remove(&surface);
        host.frame(surface, ms)?;
        let mut steps = 0;
        loop {
            let ui = ui(host.parts().0, surface)?;
            let (settled, reasons) = motion(ui);
            if settled || steps == budget {
                return Ok(
                    json!({"surface":surface.0,"settled":settled,"wake_reasons":reasons,"steps":steps,"clock_ns":ui.tree.frame_monotonic_ns()}),
                );
            }
            host.frame(surface, step)?;
            steps += 1;
        }
    }

    fn observe(
        &mut self,
        host: &mut Host<'_, impl HostApp>,
        surface: Option<SurfaceId>,
        selector: Option<&str>,
    ) -> Result<Value, Error> {
        let surface = host.target(surface)?;
        self.leases.remove(&surface);
        let scale = host.frame(surface, 0)?;
        let session = host.parts().0;
        let (ui, _) = session
            .surfaces
            .get(&surface)
            .ok_or(Error::MissingSurface)?;
        self.epoch = self.epoch.checked_add(1).ok_or(Error::LimitExceeded)?;
        static NEXT_CAPTURE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        use std::sync::atomic::Ordering::Relaxed;
        let capture_id = NEXT_CAPTURE
            .fetch_update(Relaxed, Relaxed, |id| id.checked_add(1))
            .map_err(|_| Error::LimitExceeded)?;
        let snapshot = observe::capture(ui, &mut session.text, scale, capture_id)?;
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
            result["element_token"] = json!(token);
            result["element"] = json!(snapshot.elements[token]);
        } else {
            result["elements"] = json!(snapshot.elements);
        }
        self.leases.insert(surface, snapshot.lease);
        Ok(result)
    }
}

impl DriverInput {
    fn events(self) -> Result<(InputEvent, Option<InputEvent>), Error> {
        let finite = |pair: &[f32; 2]| pair.iter().all(|number| number.is_finite());
        let valid = match &self {
            Self::PointerDown { point } | Self::PointerUp { point } | Self::Click { point } => {
                finite(point)
            }
            Self::PointerMove { point, delta } | Self::Scroll { point, delta } => {
                finite(point) && finite(delta)
            }
            Self::KeyDown { .. } | Self::KeyUp { .. } | Self::Text { .. } => true,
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
