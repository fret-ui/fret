//! Native event-loop orchestration and docking commands.

#[cfg(feature = "backend-cpu")]
pub(super) mod dock_damage;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
mod dock_paint;
mod drag;
#[cfg(test)]
mod hostile;
mod input;
mod multiview;
mod redraw;
mod wait_pacer;
#[cfg(feature = "external-driver")]
pub(super) use redraw::RedrawActions;

pub(super) use drag::MouseDrag;
pub(super) use input::FileDropTarget;
pub(super) use input::{DockGestures, DockScroll};

use std::{collections::BTreeMap, time::Instant};

use accesskit_xplat::WindowEvent as AccessEventKind;
use fret_core::behaviors::KeepLifecycle;
use fret_core::{FrameClockSample, FrameStage, InputEvent, InputResponse, LockOwner, UiCue};
use fret_data::frame::{PublishedAction, SurfaceFrameInput};
use fret_render::DrawList;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::window::{WindowAttributes, WindowId};

use super::docking::DockModalScope;
#[cfg(feature = "backend-wgpu")]
use super::gpu::GpuRecovery;
use super::window::{PlatformWindowSeam, WindowOptions, live_window, window_attributes};
use super::{
    ActiveDocumentPane, ClipboardService, CloseDecision, ClosePlan, CloseReason, HostApp,
    HostCommand, HostError, HostEvent, HostSession, HostedSurface, NativePopupPolicy, SurfaceRole,
    Surfaces,
};
use crate::{HostWindowId, SurfaceId};

// Count each command in a batch so a single large submission also yields to winit.
pub(super) const HOST_EVENT_BUDGET: usize = 64;

pub(super) struct Driver<A> {
    #[cfg(feature = "external-driver")]
    external_driver: Option<Box<super::automation::ExternalDriverRuntime>>,
    pub(super) session: HostSession,
    pub(super) app: A,
    pub(super) check_popup_lifetimes: bool,
    pub(super) popup_work_area_check: Option<Instant>,
    pub(super) popup_outside_presses: super::popup::PopupOutsidePresses,
    pub(super) popup_blurs: Vec<super::PopupOpening>,
    pub(super) overlay_menu_blurs: Vec<(SurfaceId, fret_core::behaviors::OpeningId)>,
    pub(super) overlay_hover_dirty: bool,
    pub(super) window_ids: Vec<HostWindowId>,
    popup_escape: bool,
    dispatch_interrupted_by_redraw: bool,
    pending_raw_releases: Vec<input::PendingRawRelease>,
    pending_wheel: Option<input::WheelBatch>,
    semantic_flushes: BTreeMap<SurfaceId, Option<Instant>>,
    wait_pacer: wait_pacer::WaitPacer,
    #[cfg(feature = "backend-wgpu")]
    pub(super) gpu_recovery: GpuRecovery,
    #[cfg(feature = "backend-wgpu")]
    timer_frames: Vec<winit::window::WindowId>,
}

pub(super) struct ExitClose {
    plan: ClosePlan,
    reason: CloseReason,
    decision: CloseDecision,
}

pub(super) struct PaneClose {
    plan: ClosePlan,
    upstream: dockspace::ClosePlan,
    decision: CloseDecision,
}

impl ExitClose {
    pub(super) fn covers(&self, surface: SurfaceId) -> bool {
        self.plan.surfaces.contains(&surface)
    }

    fn resolve(&mut self, decision: CloseDecision) {
        if self.decision == CloseDecision::Defer {
            self.decision = decision;
        }
    }

    fn resume_window_close(self) -> Option<(ClosePlan, CloseDecision)> {
        (self.reason == CloseReason::Window).then_some((self.plan, self.decision))
    }

    fn session_decision(pending: &[Self]) -> CloseDecision {
        if pending
            .iter()
            .any(|close| close.decision == CloseDecision::Cancel)
        {
            CloseDecision::Cancel
        } else if pending
            .iter()
            .all(|close| close.decision == CloseDecision::Allow)
        {
            CloseDecision::Allow
        } else {
            CloseDecision::Defer
        }
    }
}

impl<A> Driver<A> {
    pub(in crate::session) fn new(session: HostSession, app: A) -> Self {
        Self {
            #[cfg(feature = "external-driver")]
            external_driver: None,
            session,
            app,
            check_popup_lifetimes: false,
            popup_work_area_check: None,
            popup_outside_presses: Default::default(),
            popup_blurs: Vec::new(),
            overlay_menu_blurs: Vec::new(),
            overlay_hover_dirty: false,
            window_ids: Vec::new(),
            popup_escape: false,
            dispatch_interrupted_by_redraw: false,
            pending_raw_releases: Vec::new(),
            pending_wheel: None,
            semantic_flushes: BTreeMap::new(),
            wait_pacer: Default::default(),
            #[cfg(feature = "backend-wgpu")]
            gpu_recovery: Default::default(),
            #[cfg(feature = "backend-wgpu")]
            timer_frames: Vec::new(),
        }
    }
}

#[cfg(feature = "external-driver")]
impl<A: HostApp> Driver<A> {
    pub(super) fn with_external_driver(
        mut self,
        runtime: Option<super::automation::ExternalDriverRuntime>,
    ) -> Self {
        self.external_driver = runtime.map(Box::new);
        self
    }

    pub(super) fn detach_external_driver(&mut self) {
        if let Some(mut runtime) = self.external_driver.take() {
            runtime.release_clock(&mut self.session);
        }
    }

    pub(super) fn external_effects(
        &mut self,
        events: &dyn ActiveEventLoop,
        window: HostWindowId,
        surface: SurfaceId,
    ) -> InputResponse {
        self.actions_for_surface(events, window, surface, None, InputResponse::default())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ModalInputLock {
    pub(super) window: HostWindowId,
    pub(super) pane: Option<SurfaceId>,
}

impl ModalInputLock {
    fn blocks_window(
        self,
        window: HostWindowId,
        authorized_popup_owner: impl Fn(HostWindowId) -> Option<(HostWindowId, SurfaceId)>,
    ) -> bool {
        self.popup_depth(window, authorized_popup_owner).is_none()
    }

    fn popup_depth(
        self,
        mut window: HostWindowId,
        authorized_popup_owner: impl Fn(HostWindowId) -> Option<(HostWindowId, SurfaceId)>,
    ) -> Option<usize> {
        let mut depth = 0;
        while window != self.window {
            let (owner, owner_surface) = authorized_popup_owner(window)?;
            // A native popup is allocated after its owner.
            if owner >= window || self.blocks_pane(owner, Some(owner_surface)) {
                return None;
            }
            depth += 1;
            window = owner;
        }
        Some(depth)
    }

    fn innermost(
        self,
        candidates: impl Iterator<Item = (Self, u64)>,
        owner: impl Fn(HostWindowId) -> Option<(HostWindowId, SurfaceId)>,
    ) -> Self {
        candidates
            .filter_map(|(lock, opening)| {
                let depth = self.popup_depth(lock.window, &owner)?;
                Some(((depth, opening), lock))
            })
            .max_by_key(|&(order, _)| order)
            .map_or(self, |(_, lock)| lock)
    }

    fn blocks_pane(self, window: HostWindowId, target: Option<SurfaceId>) -> bool {
        self.pane_scope(window).blocks(target)
    }

    fn pane_scope(self, window: HostWindowId) -> DockModalScope {
        if self.window == window
            && let Some(pane) = self.pane
        {
            DockModalScope::Pane(pane)
        } else {
            DockModalScope::Open
        }
    }

    pub(super) fn blocks_target(
        self,
        host: &HostSession,
        window: HostWindowId,
        target: Option<SurfaceId>,
    ) -> bool {
        host.modal_window_blocked(window, Some(self))
            || self.blocks_pane(window, target.or_else(|| host.windows.get(&window)?.active))
    }
}

impl HostSession {
    fn owns_close_plan(&self, plan: &ClosePlan) -> bool {
        if self
            .windows
            .get(&plan.window)
            .is_none_or(|window| window.retiring)
        {
            return false;
        }
        let owned = self.window_surfaces(plan.window);
        owned == plan.surfaces
            || owned.len() == plan.surfaces.len()
                && owned.iter().all(|surface| plan.surfaces.contains(surface))
    }

    pub(super) fn revoke_window_close(&mut self, window: HostWindowId) {
        self.deferred_close.remove(&window);
        if let Some(pending) = &mut self.exit_pending
            && let Some(close) = pending.iter_mut().find(|close| close.plan.window == window)
        {
            close.decision = CloseDecision::Cancel;
        }
    }

    fn surface_modal_opening(&self, surface: SurfaceId) -> Option<u64> {
        let (ui, _) = self.surfaces.get(&surface)?;
        let modal = ui.tree.active_modal_for(ui.root, ui.root).or_else(|| {
            let frame = self.dock.as_ref()?.presented.as_ref()?;
            if frame.surface.overlay_surface() != Some(surface)
                || !ui.tree.has_interactive_modal(ui.root)
            {
                return None;
            }
            ui.tree
                .surface_layers(ui.root)
                .rev()
                .find_map(|layer| ui.tree.active_modal_for(ui.root, layer.root))
        })?;
        ui.tree.layer_open_generation(modal.root)
    }

    fn check_pane_transfer(&mut self, surface: SurfaceId) -> Result<(), HostError> {
        if self.exiting || self.exit_pending.is_some() {
            return Err(HostError::SessionClosing);
        }
        let owner = self
            .window_for_surface(surface)
            .unwrap_or(HostWindowId::PRIMARY);
        if self.surface_is_closing(surface)
            || self.surface_modal_opening(surface).is_some()
            || self.modal_blocks_target(owner, Some(surface))
        {
            return Err(HostError::Dock);
        }
        Ok(())
    }

    fn resolved_surface_role(&self, app: &impl HostApp, surface: SurfaceId) -> SurfaceRole {
        match app.surface_role(surface) {
            SurfaceRole::Automatic
                if self
                    .dock
                    .as_ref()
                    .is_some_and(|dock| dock.is_window_chrome(surface)) =>
            {
                SurfaceRole::Utility
            }
            SurfaceRole::Automatic => SurfaceRole::Document,
            explicit => explicit,
        }
    }

    fn dock_modal_pane(&self) -> Option<SurfaceId> {
        let dock = self.dock.as_ref()?;
        let frame = dock.presented.as_ref()?;
        if let Some(overlay) = frame.surface.overlay_surface()
            && self.surface_modal_opening(overlay).is_some()
        {
            return Some(overlay);
        }
        frame
            .surface
            .all_panes()
            .filter(|pane| dock.is_primary_item(pane.item()))
            .filter_map(|pane| {
                let surface = dock.surface(pane.item());
                Some((self.surface_modal_opening(surface)?, surface))
            })
            .max()
            .map(|(_, surface)| surface)
    }

    fn window_modal(&self, id: HostWindowId) -> Option<(ModalInputLock, u64)> {
        let window = self.windows.get(&id).filter(|window| !window.retiring)?;
        let pane = if id == HostWindowId::PRIMARY && self.dock.is_some() {
            Some(self.dock_modal_pane()?)
        } else {
            None
        };
        let opening = self.surface_modal_opening(pane.or(window.active)?)?;
        (self.window_input_is_live(id)
            && self.popup_route_is_live(id)
            && window.window.is_minimized() != Some(true))
        .then_some((ModalInputLock { window: id, pane }, opening))
    }

    pub(super) fn modal_input_lock(&mut self) -> Option<ModalInputLock> {
        let candidates = || self.windows.keys().filter_map(|&id| self.window_modal(id));
        // Keep the outer modal as the family's owner while a descendant is active.
        let outer = self
            .modal_lock_window_id
            .and_then(|id| self.window_modal(id))
            .or_else(|| candidates().min_by_key(|&(_, opening)| opening));
        let lock = outer
            .map(|(outer, _)| outer.innermost(candidates(), |id| self.authorized_popup_owner(id)));
        self.modal_lock_window_id = outer.map(|(lock, _)| lock.window);
        if self.modal_shortcut_lock != lock {
            // A keyboard or host command can change ownership between mouse samples.
            for window in self.windows.values_mut() {
                window.reset_titlebar();
            }
            self.modal_shortcut_lock = lock;
            self.cancel_blocked_window_chords(lock);
        }
        if let Some((id, owner @ (LockOwner::EngineFpsLook | LockOwner::EngineCameraOrbit))) =
            self.pointer_lock.locked_window()
            && self.engine_pointer_lock_blocked(id, lock)
            && let Some(window) = self.windows.get_mut(&id)
        {
            self.driver.mouse_motion.discard_locked(id, owner);
            self.pointer_lock.release(id, window);
        }
        let focus = lock.and_then(|lock| {
            let window = self.windows.get(&lock.window)?;
            Some((lock.window, window.popup.is_some()))
        });
        if focus != self.modal_focus_owner {
            let previous = std::mem::replace(&mut self.modal_focus_owner, focus);
            if let Some((owner, popup)) = focus
                && (popup || previous.is_some_and(|(_, popup)| popup))
                && let Some(window) = self.windows.get_mut(&owner)
                && !window.window.focused()
            {
                window.activate_popup_owner();
            }
        }
        let primary = HostWindowId::PRIMARY;
        if self.dock.is_some() {
            let scope = self.dock_modal_scope(lock);
            if let Some(dock) = &mut self.dock
                && dock.a11y.set_modal_scope(scope)
                && let Some(window) = self.windows.get(&primary)
            {
                window.request_redraw();
            }
        }
        lock
    }

    fn cancel_blocked_window_chords(&mut self, lock: Option<ModalInputLock>) {
        let Some(lock) = lock else {
            return;
        };
        let blocked: Vec<_> = self
            .windows
            .iter()
            .filter_map(|(&id, window)| {
                (!window.retiring && lock.blocks_target(self, id, window.active))
                    .then_some(window.active)
                    .flatten()
            })
            .collect();
        for surface in blocked {
            if let Some((ui, _)) = self.surfaces.get_mut(&surface) {
                ui.tree.cancel_key_chord(ui.root);
            }
        }
    }

    fn modal_blocks_window(&mut self, id: HostWindowId) -> bool {
        let lock = self.modal_input_lock();
        self.modal_window_blocked(id, lock)
    }

    fn modal_window_blocked(&self, id: HostWindowId, lock: Option<ModalInputLock>) -> bool {
        !self.window_input_is_live(id)
            || !self.popup_route_is_live(id)
            || lock.is_some_and(|lock| {
                lock.blocks_window(id, |window| self.authorized_popup_owner(window))
            })
    }

    fn modal_blocks_engine_pointer_lock(&mut self, id: HostWindowId) -> bool {
        let lock = self.modal_input_lock();
        self.engine_pointer_lock_blocked(id, lock)
    }

    fn engine_pointer_lock_blocked(&self, id: HostWindowId, lock: Option<ModalInputLock>) -> bool {
        let has_modal = |surface| {
            self.surfaces
                .get(&surface)
                .is_some_and(|(ui, _)| ui.tree.has_interactive_modal(ui.root))
        };
        self.modal_window_blocked(id, lock)
            || self.windows.get(&id).is_none_or(|window| {
                window.active.is_some_and(has_modal)
                    || id == HostWindowId::PRIMARY
                        && self.dock.as_ref().is_some_and(|dock| {
                            dock.presented.as_ref().is_some_and(|frame| {
                                frame.surface.all_panes().any(|pane| {
                                    dock.is_primary_item(pane.item())
                                        && has_modal(dock.surface(pane.item()))
                                })
                            })
                        })
            })
    }

    fn modal_blocks_dock_chrome(&mut self) -> bool {
        let lock = self.modal_input_lock();
        self.dock_modal_scope(lock).blocks(None)
    }

    fn dock_modal_scope(&self, lock: Option<ModalInputLock>) -> DockModalScope {
        let id = HostWindowId::PRIMARY;
        if self.modal_window_blocked(id, lock) {
            DockModalScope::Blocked
        } else {
            lock.map_or(DockModalScope::Open, |lock| lock.pane_scope(id))
        }
    }

    pub(in crate::session) fn ime_input_denied(&self, id: HostWindowId) -> bool {
        #[cfg(feature = "external-driver")]
        if self.driver_denies_input(id) {
            return true;
        }
        !self.popup_route_is_live(id)
            || id == HostWindowId::PRIMARY
                && self
                    .dock
                    .as_ref()
                    .is_some_and(|dock| dock.input.focused_splitter().is_some())
    }
    pub(in crate::session) fn ime_blocked(&mut self, id: HostWindowId) -> bool {
        self.ime_input_denied(id) || self.modal_blocks_target(id, None)
    }

    pub(super) fn modal_blocks_target(
        &mut self,
        id: HostWindowId,
        surface: Option<SurfaceId>,
    ) -> bool {
        match self.modal_input_lock() {
            Some(lock) => lock.blocks_target(self, id, surface),
            None => self.modal_window_blocked(id, None),
        }
    }

    pub(super) fn modal_blocks_target_readonly(
        &self,
        id: HostWindowId,
        surface: Option<SurfaceId>,
    ) -> bool {
        let candidates = || {
            self.windows
                .keys()
                .filter_map(|&window| self.window_modal(window))
        };
        let outer = self
            .modal_lock_window_id
            .and_then(|window| self.window_modal(window))
            .or_else(|| candidates().min_by_key(|&(_, opening)| opening));
        let lock = outer.map(|(outer, _)| {
            outer.innermost(candidates(), |window| self.authorized_popup_owner(window))
        });
        match lock {
            Some(lock) => lock.blocks_target(self, id, surface),
            None => self.modal_window_blocked(id, None),
        }
    }

    fn window_input_is_live(&self, id: HostWindowId) -> bool {
        self.dock
            .as_ref()
            .is_none_or(|dock| dock.native.route_is_live(id))
    }
}

#[derive(Default)]
struct PostPublishHostEffects {
    actions: Vec<PublishedAction>,
    cues: Vec<UiCue>,
    #[cfg(any(
        test,
        feature = "external-driver",
        feature = "backend-cpu",
        feature = "backend-wgpu"
    ))]
    has_settlements: bool,
    error: Option<HostError>,
}

fn publish_host_effects(
    app: &mut impl HostApp,
    surface: SurfaceId,
    ui: &mut HostedSurface,
    response: &mut InputResponse,
    text: &mut fret_core::text::TextLayoutCache,
    frame: Option<(SurfaceFrameInput, FrameClockSample)>,
) -> Result<PostPublishHostEffects, HostError> {
    let epoch = ui.join_frame_epoch(frame.map(|(_, clock)| clock.frame_epoch));
    let input = frame.map(|(mut input, clock)| {
        input.root = ui.root;
        input.with_wall_clock(clock)
    });
    ui.tree
        .flush_diagnostics(epoch, FrameStage::InputArbitration);
    let (batch, error) = ui.publish_mounts_with_app(surface, text, app, (input, epoch))?;
    #[cfg(any(
        test,
        feature = "external-driver",
        feature = "backend-cpu",
        feature = "backend-wgpu"
    ))]
    let has_settlements = batch
        .as_ref()
        .is_some_and(|batch| !batch.settlements().is_empty());
    let (actions, confirmations) = batch
        .map(|batch| {
            let (_, actions, confirmations, _) = batch.into_parts();
            (actions, confirmations)
        })
        .unwrap_or_default();
    let revision = ui.store.value_revision();
    if error.is_none() {
        let attempts: Vec<_> = ui.tree.drain_dismiss_attempts().collect();
        for attempt in attempts {
            if !ui.tree.is_current_dismiss_attempt(attempt) {
                let _ = ui.tree.resolve_dismiss_attempt(attempt, false);
                continue;
            }
            let accept = app.accept_dismiss_attempt(surface, ui, attempt);
            if accept && ui.controls.manages_dismissal(attempt.root) {
                response.consumed |=
                    ui.controls
                        .dismiss_attempt(&mut ui.tree, &mut ui.store, attempt);
            } else {
                let _ = ui.tree.resolve_dismiss_attempt(attempt, accept);
            }
        }
    }
    for request in confirmations {
        if !request.event().input_is_current(&ui.tree) {
            continue;
        }
        let approved = request.actions().iter().all(|(action, prompt)| {
            app.confirm_authored_action(surface, request.event(), *action, prompt)
        });
        ui.store.resolve_confirmation(&ui.tree, request, approved);
    }
    ui.request_publication_after(revision);
    Ok(PostPublishHostEffects {
        actions,
        cues: ui.tree.drain_cues().collect(),
        #[cfg(any(
            test,
            feature = "external-driver",
            feature = "backend-cpu",
            feature = "backend-wgpu"
        ))]
        has_settlements,
        error,
    })
}

fn report_publication_error(
    app: &mut impl HostApp,
    window: HostWindowId,
    ui: &mut HostedSurface,
    response: &mut InputResponse,
    error: &HostError,
) {
    response.suppressed = true;
    response.pointer_lock = ui
        .tree
        .take_pointer_lock_request()
        .or(response.pointer_lock)
        .filter(|lock| !lock);
    app.on_error(window, &error.to_string());
}

pub(in crate::session) struct ActionServices<'a> {
    clipboard: &'a mut ClipboardService,
    hooks: Option<(
        &'a mut Option<crate::app_host::ActionHandler>,
        &'a mut crate::TextureUploads,
    )>,
}

impl<'a> From<&'a mut ClipboardService> for ActionServices<'a> {
    fn from(clipboard: &'a mut ClipboardService) -> Self {
        Self {
            clipboard,
            hooks: None,
        }
    }
}

impl<'a>
    From<(
        &'a mut ClipboardService,
        &'a mut Option<crate::app_host::ActionHandler>,
        &'a mut crate::TextureUploads,
    )> for ActionServices<'a>
{
    fn from(
        (clipboard, handler, textures): (
            &'a mut ClipboardService,
            &'a mut Option<crate::app_host::ActionHandler>,
            &'a mut crate::TextureUploads,
        ),
    ) -> Self {
        Self {
            clipboard,
            hooks: Some((handler, textures)),
        }
    }
}

impl ActionServices<'_> {
    fn reborrow(&mut self) -> ActionServices<'_> {
        ActionServices {
            clipboard: self.clipboard,
            hooks: self
                .hooks
                .as_mut()
                .map(|(handler, textures)| (&mut **handler, &mut **textures)),
        }
    }
}

#[derive(Debug)]
pub(super) enum ActionEvent<'a> {
    Input(Option<&'a InputEvent>),
    EngineMotion(&'a InputEvent),
}

impl<'a> From<Option<&'a InputEvent>> for ActionEvent<'a> {
    fn from(event: Option<&'a InputEvent>) -> Self {
        Self::Input(event)
    }
}

pub(super) fn drain_actions<'a, 'event>(
    app: &mut impl HostApp,
    services: impl Into<ActionServices<'a>>,
    (window, surface): (HostWindowId, SurfaceId),
    ui: &mut HostedSurface,
    event: impl Into<ActionEvent<'event>>,
    response: &mut InputResponse,
    text: &mut fret_core::text::TextLayoutCache,
) -> Vec<HostCommand> {
    let event = event.into();
    // Dispatch can enqueue actions, cues or edits even on a clean surface.
    // Recheck after dispatch and always deliver the event to on_actions.
    let effects = if matches!(event, ActionEvent::Input(Some(sample)) if ui.can_defer_input_flush(surface, sample, app))
        && !ui.tree.has_pending_dismiss_attempt(ui.root)
        && !ui.tree.has_pending_drag_events()
    {
        let epoch = ui.join_frame_epoch(None);
        ui.tree
            .flush_diagnostics(epoch, FrameStage::InputArbitration);
        PostPublishHostEffects {
            cues: ui.tree.drain_cues().collect(),
            ..PostPublishHostEffects::default()
        }
    } else {
        match publish_host_effects(app, surface, ui, response, text, None) {
            Ok(effects) => effects,
            Err(error) => {
                report_publication_error(app, window, ui, response, &error);
                return Vec::new();
            }
        }
    };
    let event = match event {
        ActionEvent::Input(event) => event,
        // Mount publication can open a modal before the app receives the raw motion.
        ActionEvent::EngineMotion(event) => {
            (effects.error.is_none() && !ui.tree.has_interactive_modal(ui.root)).then_some(event)
        }
    };
    let (commands, error) = deliver_host_effects(
        app,
        services.into(),
        ActionDelivery {
            surface,
            ui,
            event,
            response,
            text,
        },
        effects,
    );
    if let Some(error) = error {
        report_publication_error(app, window, ui, response, &error);
    }
    response.pointer_lock = ui
        .tree
        .take_pointer_lock_request()
        .or(response.pointer_lock);
    commands
}

struct ActionDelivery<'a> {
    surface: SurfaceId,
    ui: &'a mut HostedSurface,
    event: Option<&'a InputEvent>,
    response: &'a mut InputResponse,
    text: &'a mut fret_core::text::TextLayoutCache,
}

fn deliver_host_effects(
    app: &mut impl HostApp,
    services: ActionServices<'_>,
    ActionDelivery {
        surface,
        ui,
        event,
        response,
        text,
    }: ActionDelivery<'_>,
    effects: PostPublishHostEffects,
) -> (Vec<HostCommand>, Option<HostError>) {
    let PostPublishHostEffects {
        mut actions,
        cues,
        error,
        ..
    } = effects;
    #[cfg(feature = "devtools")]
    let error = error.or(ui
        .inspector_actions(surface, app, event, response, &mut actions)
        .err());
    ui.delivered_edits.authorize(&mut actions, &ui.tree);
    ui.published_actions = actions;
    response.suppressed |= error.is_some();
    let revision = ui.store.value_revision();
    let mut commands = app.on_actions(surface, ui, event, response, services.clipboard, text);
    let remaining = ui.take_published_actions();
    if let Some((Some(handler), textures)) = services.hooks {
        let mut context = crate::ActionContext::new(
            surface,
            ui,
            textures,
            services.clipboard,
            text,
            &mut commands,
        );
        for item in &remaining {
            handler(&mut context, item);
        }
    } else {
        for item in remaining {
            app.unhandled_published_action(surface, item);
        }
    }
    if !cues.is_empty() {
        #[cfg(feature = "devtools")]
        ui.inspector_cues(&cues);
        app.on_cues(surface, &cues);
    }
    ui.request_publication_after(revision);
    (commands, error)
}

fn preempt_edit_leases(
    app: &mut impl HostApp,
    mut services: ActionServices<'_>,
    (window, surface): (HostWindowId, SurfaceId),
    ui: &mut HostedSurface,
    response: &mut InputResponse,
    text: &mut fret_core::text::TextLayoutCache,
) -> Vec<HostCommand> {
    ui.delivered_edits
        .cancel_input(&mut ui.tree, &mut ui.store, &mut ui.controls, ui.root);
    let mut commands = drain_actions(
        app,
        services.reborrow(),
        (window, surface),
        ui,
        None,
        response,
        text,
    );
    if !ui.delivered_edits.is_empty() {
        let effects = PostPublishHostEffects {
            actions: ui.delivered_edits.cancel_all(),
            cues: Vec::new(),
            #[cfg(any(
                test,
                feature = "external-driver",
                feature = "backend-cpu",
                feature = "backend-wgpu"
            ))]
            has_settlements: false,
            error: None,
        };
        commands.extend(
            deliver_host_effects(
                app,
                services,
                ActionDelivery {
                    surface,
                    ui,
                    event: None,
                    response,
                    text,
                },
                effects,
            )
            .0,
        );
    }
    commands
}

pub(super) fn suspend_surface<'a>(
    app: &mut impl HostApp,
    services: impl Into<ActionServices<'a>>,
    surfaces: &mut Surfaces,
    (window, surface): (HostWindowId, SurfaceId),
    text: &mut fret_core::text::TextLayoutCache,
) -> Vec<HostCommand> {
    let Some((ui, lifecycle)) = surfaces.get_mut(&surface) else {
        return Vec::new();
    };
    let mut services = services.into();
    let mut commands = Vec::new();
    if ui.tree.has_pending_drag_events() {
        commands.extend(drain_actions(
            app,
            services.reborrow(),
            (window, surface),
            ui,
            None,
            &mut InputResponse::default(),
            text,
        ));
    }
    ui.suspend();
    commands.extend(drain_actions(
        app,
        services.reborrow(),
        (window, surface),
        ui,
        None,
        &mut InputResponse::default(),
        text,
    ));
    if *lifecycle == KeepLifecycle::Destroy && !ui.delivered_edits.is_empty() {
        let actions = ui.delivered_edits.cancel_all();
        let effects = PostPublishHostEffects {
            actions,
            cues: Vec::new(),
            #[cfg(any(
                test,
                feature = "external-driver",
                feature = "backend-cpu",
                feature = "backend-wgpu"
            ))]
            has_settlements: false,
            error: None,
        };
        commands.extend(
            deliver_host_effects(
                app,
                services.reborrow(),
                ActionDelivery {
                    surface,
                    ui,
                    event: None,
                    response: &mut InputResponse::default(),
                    text,
                },
                effects,
            )
            .0,
        );
    }
    match lifecycle {
        KeepLifecycle::Release => ui.list = DrawList::new(),
        KeepLifecycle::Destroy => remove_surface(app, surfaces, surface),
        KeepLifecycle::Keep => {}
    }
    commands
}

pub(super) fn remove_surface(app: &mut impl HostApp, surfaces: &mut Surfaces, surface: SurfaceId) {
    if let Some((mut ui, _)) = surfaces.remove(&surface) {
        let tree = ui.tree.id();
        app.on_surface_destroyed(surface, &mut ui);
        ui.store.remove_tree(tree);
    }
}

impl<A: HostApp> Driver<A> {
    fn open_startup_windows(&mut self, event_loop: &dyn ActiveEventLoop) -> Result<(), HostError> {
        let id = HostWindowId::PRIMARY;
        let host = &mut self.session;
        let attributes = window_attributes(&host.config);
        let options = WindowOptions::from(&host.config);
        host.open(event_loop, id, attributes, options)?;
        let window = host
            .windows
            .get_mut(&id)
            .ok_or(HostError::WindowUnavailable(id))?;
        if host.dock.is_none() {
            window.pending = Some(SurfaceId::ROOT);
        }
        window.request_redraw();
        self.restore_dock_windows(event_loop);
        Ok(())
    }

    pub(super) fn commands(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        commands: Vec<HostCommand>,
    ) {
        for command in commands {
            if let Err(error) = self.command(event_loop, command) {
                self.app.on_error(HostWindowId::PRIMARY, &error.to_string());
            }
        }
        self.run_dock_effects(event_loop, Vec::new());
        self.session.wake_texture_consumers();
    }

    fn command(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        command: HostCommand,
    ) -> Result<(), HostError> {
        use HostCommand::*;
        let host = &mut self.session;
        match command {
            OpenWindow { surface, config } => {
                let id = HostWindowId(host.next_window);
                host.next_window += 1;
                self.open_independent(
                    event_loop,
                    surface,
                    id,
                    window_attributes(&config),
                    WindowOptions::from(&config),
                )?;
                if let Some(window) = live_window(&mut self.session.windows, id) {
                    window.titlebar = super::TitlebarState::new(id, &config);
                }
            }
            SetWindowChromeSlots(config) => {
                self.set_window_chrome_slots(event_loop, config)?;
            }
            FloatPane(surface) => {
                host.check_pane_transfer(surface)?;
                host.dock.as_mut().ok_or(HostError::Dock)?.float(surface)?;
                self.request_dock_redraw();
            }
            TearOutPane(surface) => self.tear_out_dock_pane(event_loop, surface)?,
            DockPane(surface) => {
                self.dock_native_pane(event_loop, surface)?;
            }
            Show(surface) => {
                if let Some(id) = host.prepare_show(&mut self.app, surface)? {
                    let staged = !host.window_input_is_live(id);
                    let window = live_window(&mut host.windows, id)
                        .ok_or(HostError::WindowUnavailable(id))?;
                    if staged {
                        if let Some(binding) = host
                            .dock
                            .as_mut()
                            .and_then(|dock| dock.native.windows.get_mut(&id))
                        {
                            binding.activate = true;
                        }
                    } else {
                        window.activate();
                    }
                    window.request_redraw();
                } else if host.dock.is_some() {
                    self.request_dock_redraw();
                } else {
                    let id = HostWindowId::PRIMARY;
                    let window = live_window(&mut host.windows, id)
                        .ok_or(HostError::WindowUnavailable(id))?;
                    window.pending = (window.active != Some(surface)).then_some(surface);
                    window.request_redraw();
                }
            }
            CloseTab(surface) => self.close_tab(event_loop, surface)?,
            OpenPopup(popup) => self.open_popup(event_loop, popup, NativePopupPolicy::Menu)?,
            OpenPopupWithPolicy { popup, policy } => self.open_popup(event_loop, popup, policy)?,
            ClosePopup(surface) => self.close_popup(event_loop, surface),
            ClosePopupOpening(opening) => self.close_popup_opening(event_loop, opening),
            OpenAnchoredMenu(menu) => self.open_anchored_menu(event_loop, menu)?,
            CloseAnchoredMenu(surface) => self.close_anchored_menu(event_loop, surface),
            Zoom { window: id, factor } => {
                if let Some(window) = live_window(&mut host.windows, id)
                    && factor.is_finite()
                    && window.coordinates.zoom() != factor.clamp(0.25, 4.0)
                {
                    window.invalidate_popout();
                    window.coordinates.set_zoom(factor.clamp(0.25, 4.0));
                    #[cfg(target_os = "windows")]
                    window.invalidate_ime_area();
                    window.extracted = None;
                    window.request_redraw();
                }
                self.sync_environment(id, None, false);
            }
            SnapshotWorkspace => self.app.workspace_snapshot(host.snapshot_workspace()?),
            SnapshotBlackbox => {
                let frames: Vec<_> = host.driver.blackbox(Instant::now()).copied().collect();
                self.app.blackbox_snapshot(&frames);
            }
            #[cfg(feature = "backend-wgpu")]
            SuspendGraphics => {
                host.suspend_graphics(&mut self.app);
                for (&id, window) in &mut host.windows {
                    window.clear_compositor_layers(id, &mut self.app);
                }
                let retiring: Vec<_> = host
                    .windows
                    .iter()
                    .filter_map(|(&id, window)| window.retiring.then_some(id))
                    .collect();
                for id in retiring {
                    self.finish_retirement(id);
                }
            }
            #[cfg(feature = "backend-wgpu")]
            ResumeGraphics
                if host.rendering.gpu_suspended && self.gpu_recovery.deadline().is_some() =>
            {
                host.rendering.gpu_suspended = false;
            }
            #[cfg(feature = "backend-wgpu")]
            ResumeGraphics => host.resume_graphics(&mut self.app)?,
            Redraw(surface) => {
                if let Some((ui, _)) = host.surfaces.get_mut(&surface) {
                    ui.pane.redraw();
                    #[cfg(target_os = "macos")]
                    if host
                        .macos_menus
                        .as_ref()
                        .and_then(|menus| menus.active_owner())
                        == Some(surface)
                        && host
                            .dock
                            .as_ref()
                            .is_some_and(|dock| dock.placement(surface).is_none())
                    {
                        self.app.refresh_native_menu(surface, ui);
                    }
                }
                if let Some(id) = host.window_for_surface(surface)
                    && let Some(window) = live_window(&mut host.windows, id)
                {
                    window.request_redraw();
                }
            }
            FlushSemantics(surface) => {
                if host.window_for_surface(surface).is_some() {
                    self.semantic_flushes.insert(surface, None);
                }
            }
            #[cfg(feature = "vello")]
            RemoveVelloLayer(texture) => {
                let _ = host.remove_vello_layer(texture);
            }
            SetPointerLock { window: id, owner } => {
                let blocked = match owner {
                    LockOwner::EngineFpsLook | LockOwner::EngineCameraOrbit => {
                        host.modal_blocks_engine_pointer_lock(id)
                    }
                    LockOwner::FretWidget => host.modal_blocks_target(id, None),
                    LockOwner::None => false,
                };
                let window =
                    live_window(&mut host.windows, id).ok_or(HostError::WindowUnavailable(id))?;
                if blocked
                    || owner != LockOwner::None && !window.has_focus()
                    || !host.pointer_lock.set(id, window, owner)
                {
                    return Err(HostError::PointerLockRejected(id));
                }
            }
            Exit => self.request_exit(event_loop),
            command => {
                let unhandled = super::commands::dispatch_window_action(
                    command,
                    &mut self.app,
                    |id, action| {
                        live_window(&mut host.windows, id)
                            .map_or(Ok(()), |window| action.apply(window.window.as_ref()))
                    },
                );
                debug_assert!(unhandled.is_none());
            }
        }
        Ok(())
    }

    pub(super) fn request_dock_redraw(&self) {
        if let Some(window) = self.session.windows.get(&HostWindowId::PRIMARY) {
            window.request_redraw();
        }
    }

    pub(super) fn open_independent(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: SurfaceId,
        id: HostWindowId,
        attributes: WindowAttributes,
        options: WindowOptions,
    ) -> Result<(), HostError> {
        let host = &mut self.session;
        if host.exiting || host.exit_pending.is_some() {
            return Err(HostError::SessionClosing);
        }
        if host.surface_is_reserved_for_presentation(surface) {
            return Err(HostError::SurfaceAlreadyPresented(surface));
        }
        let registered = host.surfaces.contains_key(&surface);
        host.restore_surface(&mut self.app, surface)?;
        if let Err(error) = host.open(event_loop, id, attributes, options) {
            if !registered {
                remove_surface(&mut self.app, &mut host.surfaces, surface);
            }
            return Err(error);
        }
        let window = host
            .windows
            .get_mut(&id)
            .ok_or(HostError::WindowUnavailable(id))?;
        window.pending = Some(surface);
        window.request_redraw();
        Ok(())
    }

    fn make_close_plan(&mut self, window: HostWindowId, surfaces: Vec<SurfaceId>) -> ClosePlan {
        self.session.plan_close(window, surfaces)
    }

    fn close_tab(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: SurfaceId,
    ) -> Result<(), HostError> {
        if self.session.exiting || self.session.exit_pending.is_some() {
            return Err(HostError::SessionClosing);
        }
        let id = self
            .session
            .window_for_surface(surface)
            .ok_or(HostError::SurfaceNotPresented(surface))?;
        // A tab shortcut keeps item authority even in a standalone dock window.
        // Only a native window request may close the whole pop-out.
        if let Some(dock) = &mut self.session.dock
            && (id == HostWindowId::PRIMARY || dock.native.binding(id).is_some())
        {
            dock.request_close(surface)?;
            self.approve_dock_closes(event_loop)?;
        } else {
            self.request_close(event_loop, id);
        }
        Ok(())
    }

    fn prune_stale_pane_closes(&mut self) {
        let dock = self.session.dock.as_ref();
        self.session.deferred_pane_close.retain(|_, pending| {
            pending
                .upstream
                .pending_items
                .iter()
                .any(|entry| dock.is_some_and(|dock| dock.dock.is_close_token_valid(entry.token)))
        });
    }

    pub(super) fn approve_dock_closes(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
    ) -> Result<(), HostError> {
        self.prune_stale_pane_closes();
        let Some(dock) = &mut self.session.dock else {
            return Ok(());
        };
        let mut active_items: Vec<dockspace::ItemId> = self
            .session
            .deferred_pane_close
            .values()
            .flat_map(|pending| {
                pending
                    .upstream
                    .pending_items
                    .iter()
                    .map(|entry| entry.item)
            })
            .collect();
        let mut duplicate_plans = Vec::new();
        let mut plans = Vec::new();
        for plan in std::mem::take(&mut dock.pending_closes) {
            if self
                .session
                .deferred_pane_close
                .values()
                .any(|pending| pending.upstream.request_id == plan.request_id)
            {
                continue;
            }
            if plan
                .pending_items
                .iter()
                .any(|entry| active_items.contains(&entry.item))
            {
                duplicate_plans.push(plan);
                continue;
            }
            active_items.extend(plan.pending_items.iter().map(|entry| entry.item));
            let surfaces: Vec<_> = plan
                .pending_items
                .iter()
                .map(|entry| dock.surface(entry.item))
                .collect();
            plans.push((plan, surfaces));
        }
        for duplicate in duplicate_plans {
            dock.resolve_close_plan(duplicate.request_id, CloseDecision::Cancel);
        }
        for (upstream, surfaces) in plans {
            let window = surfaces
                .first()
                .and_then(|&surface| self.session.window_for_surface(surface))
                .filter(|&window| {
                    surfaces
                        .iter()
                        .all(|&surface| self.session.window_for_surface(surface) == Some(window))
                })
                .unwrap_or(HostWindowId::PRIMARY);
            let plan = self.make_close_plan(window, surfaces);
            let decision = self.app.on_close(&plan, CloseReason::Window);
            let generation = plan.generation;
            self.session.deferred_pane_close.insert(
                generation,
                PaneClose {
                    plan,
                    upstream,
                    decision,
                },
            );
            self.settle_pane_close(event_loop, generation);
        }
        self.run_dock_effects(event_loop, Vec::new());
        self.request_dock_redraw();
        Ok(())
    }

    fn close(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        plan: ClosePlan,
        decision: CloseDecision,
    ) {
        let host = &mut self.session;
        let decision = if decision == CloseDecision::Allow
            && !host.deferred_pane_close.contains_key(&plan.generation)
            && !host.owns_close_plan(&plan)
        {
            CloseDecision::Cancel
        } else {
            decision
        };
        if let Some(waiting) = &mut host.exit_pending
            && let Some(close) = waiting.iter_mut().find(|close| close.plan == plan)
        {
            close.resolve(decision);
            self.resolve_exit(event_loop);
            return;
        }
        if let Some(pending) = host.deferred_pane_close.get_mut(&plan.generation) {
            if pending.plan == plan && pending.decision == CloseDecision::Defer {
                pending.decision = decision;
                self.settle_pane_close(event_loop, plan.generation);
            }
            return;
        }
        // Non-popup window plans were moved into exit_pending. Popup replies still
        // belong to their own window close and can settle independently.
        if host.deferred_close.get(&plan.window) != Some(&plan) || decision == CloseDecision::Defer
        {
            return;
        }
        if let Some(plan) = host.deferred_close.remove(&plan.window)
            && decision == CloseDecision::Allow
        {
            self.finish_window_closes(event_loop, vec![plan]);
        }
    }

    fn settle_pane_close(&mut self, event_loop: &dyn ActiveEventLoop, generation: u64) {
        use std::collections::hash_map::Entry;
        let host = &mut self.session;
        if host.exit_pending.is_some() {
            return;
        }
        let Entry::Occupied(pending) = host.deferred_pane_close.entry(generation) else {
            return;
        };
        if pending.get().decision == CloseDecision::Defer {
            return;
        }
        let PaneClose {
            upstream, decision, ..
        } = pending.remove();
        let previous = host.active_document_context();
        if let Some(dock) = &mut host.dock {
            dock.resolve_close_plan(upstream.request_id, decision);
            self.run_dock_effects(event_loop, Vec::new());
            self.publish_document_change(previous);
            self.request_dock_redraw();
        }
    }

    fn finish_window_closes(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        mut plans: Vec<ClosePlan>,
    ) {
        plans.retain(|plan| self.session.owns_close_plan(plan));
        for plan in &plans {
            self.session
                .closing_surfaces
                .extend(plan.surfaces.iter().map(|&surface| (surface, plan.window)));
        }
        for plan in &plans {
            self.session.retire(event_loop, plan.window);
        }
        self.publish_document_context();
        for plan in &plans {
            for &surface in &plan.surfaces {
                if self.session.closing_surfaces.get(&surface) == Some(&plan.window)
                    && self.session.window_for_surface(surface).is_none()
                {
                    self.destroy_surface(event_loop, surface);
                }
            }
            self.sync_popups(event_loop, plan.window);
        }
        for plan in plans {
            for surface in plan.surfaces {
                self.session.closing_surfaces.remove(&surface);
            }
        }
    }

    pub(super) fn remember_document(&mut self, window: HostWindowId, surface: SurfaceId) {
        let previous = self.session.active_document_context();
        self.record_document_activation(window, surface);
        self.publish_document_change(previous);
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    fn record_surface_presented(&mut self, window: HostWindowId, surface: SurfaceId) {
        let host = &mut self.session;
        if host.dock.is_none()
            && host
                .windows
                .get(&window)
                .is_some_and(|window| window.popup.is_none())
        {
            host.tab_owners.insert(surface, window);
        }
    }

    fn record_document_activation(&mut self, window: HostWindowId, surface: SurfaceId) {
        let host = &mut self.session;
        if !host.window_input_is_live(window)
            || host.windows.get(&window).is_none_or(|window| {
                window.popup.is_some()
                    || window.retiring
                    || !window.has_focus()
                    || window.active != Some(surface)
            })
        {
            return;
        }
        if host.resolved_surface_role(&self.app, surface) == SurfaceRole::Document {
            let document = ActiveDocumentPane { window, surface };
            host.documents.retain(|stored| *stored != document);
            host.documents.push(document);
        }
    }

    pub(super) fn focus_dock_surface(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: SurfaceId,
    ) {
        let previous = self.session.active_document_context();
        self.change_dock_focus(event_loop, Some(surface));
        self.publish_document_change(previous);
    }

    fn publish_document_change(&mut self, previous: Option<ActiveDocumentPane>) {
        self.session.modal_input_lock();
        if self.session.active_document_context() != previous {
            self.publish_document_context();
        }
    }

    fn publish_document_context(&mut self) {
        self.app
            .active_document_context(self.session.active_document_context());
    }

    pub(super) fn suspend(&mut self, event_loop: &dyn ActiveEventLoop, surface: SurfaceId) {
        self.settle_surface_drag(event_loop, surface);
        self.semantic_flushes.remove(&surface);
        let host = &mut self.session;
        for window in host.windows.values_mut() {
            window
                .files
                .retire_submitted(|target| target.surface() == surface);
        }
        let id = host
            .window_for_surface(surface)
            .unwrap_or(HostWindowId::PRIMARY);
        let commands = suspend_surface(
            &mut self.app,
            (
                &mut host.clipboard,
                &mut host.on_action,
                &mut host.rendering.uploads,
            ),
            &mut host.surfaces,
            (id, surface),
            &mut host.text,
        );
        if !host.surfaces.contains_key(&surface) {
            host.tab_owners.remove(&surface);
        }
        self.commands(event_loop, commands);
    }

    fn destroy_surface(&mut self, event_loop: &dyn ActiveEventLoop, surface: SurfaceId) {
        if let Some((_, lifecycle)) = self.session.surfaces.get_mut(&surface) {
            *lifecycle = KeepLifecycle::Destroy;
        }
        self.suspend(event_loop, surface);
    }

    fn request_close(&mut self, event_loop: &dyn ActiveEventLoop, id: HostWindowId) {
        if self.session.exiting
            || self.session.exit_pending.is_some()
            || self
                .session
                .windows
                .get(&id)
                .is_none_or(|window| window.retiring)
        {
            return;
        }
        if id == HostWindowId::PRIMARY {
            self.request_exit(event_loop);
        } else if let Some(binding) = self
            .session
            .dock
            .as_ref()
            .and_then(|dock| dock.native.binding(id))
        {
            let scope = dockspace::CloseScope::Surface(binding.surface);
            self.prune_stale_pane_closes();
            if self
                .session
                .deferred_pane_close
                .values()
                .any(|pending| pending.upstream.scope == scope)
            {
                return;
            }
            if let Some(dock) = self
                .session
                .dock
                .as_mut()
                .filter(|dock| dock.native.route_is_live(id))
            {
                let result = dock
                    .request_close_scope(scope)
                    .and_then(|()| self.approve_dock_closes(event_loop));
                if let Err(error) = result {
                    self.app.on_error(id, &error.to_string());
                }
            } else {
                self.drop_frame(event_loop, id);
            }
        } else if !self.session.deferred_close.contains_key(&id) {
            let surfaces = self.session.window_surfaces(id);
            let plan = self.make_close_plan(id, surfaces);
            let decision = self.app.on_close(&plan, CloseReason::Window);
            match decision {
                CloseDecision::Allow => {
                    self.finish_window_closes(event_loop, vec![plan]);
                }
                CloseDecision::Defer => {
                    self.session.deferred_close.insert(id, plan);
                }
                CloseDecision::Cancel => {}
            }
        }
    }

    fn request_exit_close(&mut self, window: HostWindowId) -> ExitClose {
        // Keep the upstream request pending until the entire exit vote settles.
        // An item close can cover the same pane but is not a window approval.
        if let Some(binding) = self
            .session
            .dock
            .as_ref()
            .and_then(|dock| dock.native.binding(window))
            && let Some(pending) = self.session.deferred_pane_close.values().find(|pending| {
                pending.plan.window == window
                    && pending.upstream.scope == dockspace::CloseScope::Surface(binding.surface)
            })
        {
            return ExitClose {
                plan: pending.plan.clone(),
                reason: CloseReason::Window,
                decision: pending.decision,
            };
        }
        if let Some(plan) = self.session.deferred_close.remove(&window) {
            ExitClose {
                plan,
                reason: CloseReason::Window,
                decision: CloseDecision::Defer,
            }
        } else {
            let plan = self.make_close_plan(window, self.session.window_surfaces(window));
            let decision = self.app.on_close(&plan, CloseReason::SessionExit);
            ExitClose {
                plan,
                reason: CloseReason::SessionExit,
                decision,
            }
        }
    }

    fn request_exit(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.session.exiting || self.session.exit_pending.is_some() {
            return;
        }
        self.cancel_dock_pointer(event_loop, HostWindowId::PRIMARY);
        self.run_dock_effects(event_loop, Vec::new());
        self.prune_stale_pane_closes();
        let mut windows: Vec<_> = self
            .session
            .windows
            .iter()
            .filter_map(|(&id, window)| (!window.retiring && window.popup.is_none()).then_some(id))
            .collect();
        windows.sort_unstable();
        self.begin_exit_vote(event_loop, windows);
    }

    fn begin_exit_vote(&mut self, event_loop: &dyn ActiveEventLoop, windows: Vec<HostWindowId>) {
        let pending = windows
            .into_iter()
            .map(|id| self.request_exit_close(id))
            .collect();
        self.session.exit_pending = Some(pending);
        self.resolve_exit(event_loop);
    }

    fn exit_plan_is_live(&self, plan: &ClosePlan) -> bool {
        if !self.session.owns_close_plan(plan) {
            return false;
        }
        let Some(adopted) = self.session.deferred_pane_close.get(&plan.generation) else {
            return true;
        };
        let Some(dock) = &self.session.dock else {
            return false;
        };
        adopted
            .upstream
            .pending_items
            .iter()
            .all(|entry| dock.dock.is_close_token_valid(entry.token))
    }

    fn resolve_exit(&mut self, event_loop: &dyn ActiveEventLoop) {
        let Some(pending) = self.session.exit_pending.as_ref() else {
            return;
        };
        let mut decision = ExitClose::session_decision(pending);
        if decision == CloseDecision::Allow
            && !pending
                .iter()
                .all(|close| self.exit_plan_is_live(&close.plan))
        {
            decision = CloseDecision::Cancel;
        }
        self.finish_exit_vote(event_loop, decision);
    }

    fn finish_exit_vote(&mut self, event_loop: &dyn ActiveEventLoop, decision: CloseDecision) {
        if decision == CloseDecision::Defer {
            return;
        }
        let Some(pending) = self.session.exit_pending.take() else {
            return;
        };
        if decision == CloseDecision::Cancel {
            let mut approvals: Vec<_> = self
                .session
                .deferred_pane_close
                .iter()
                .filter_map(|(&generation, pending)| {
                    (pending.decision != CloseDecision::Defer).then_some(generation)
                })
                .collect();
            approvals.sort_unstable();
            let mut approved = Vec::new();
            for (plan, decision) in pending
                .into_iter()
                .filter_map(ExitClose::resume_window_close)
            {
                // An adopted surface vote is atomic with exit. Even an early Allow
                // must leave the PopOut intact if another window vetoes the batch.
                if let Some(adopted) = self.session.deferred_pane_close.remove(&plan.generation) {
                    if let Some(dock) = &mut self.session.dock {
                        dock.resolve_close_plan(adopted.upstream.request_id, CloseDecision::Cancel);
                    }
                    continue;
                }
                match decision {
                    CloseDecision::Defer => {
                        if self.session.owns_close_plan(&plan) {
                            self.session.deferred_close.insert(plan.window, plan);
                        }
                    }
                    CloseDecision::Allow => {
                        approved.push(plan);
                    }
                    CloseDecision::Cancel => {}
                }
            }
            if !approved.is_empty() {
                self.finish_window_closes(event_loop, approved);
            }
            for generation in approvals {
                self.settle_pane_close(event_loop, generation);
            }
        } else {
            // Commit adopted tokens only after every window and token was validated.
            if let Some(dock) = &mut self.session.dock {
                for close in pending {
                    if let Some(adopted) =
                        self.session.deferred_pane_close.get(&close.plan.generation)
                    {
                        dock.resolve_close_plan(adopted.upstream.request_id, CloseDecision::Allow);
                    }
                }
            }
            self.force_shutdown(event_loop);
        }
    }

    fn force_shutdown(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.session.exiting {
            return;
        }
        self.session.exit_pending = None;
        self.session.deferred_close.clear();
        self.session.deferred_pane_close.clear();
        self.session.shutdown(event_loop);
        self.publish_document_context();
        let surfaces: Vec<_> = self.session.surfaces.keys().copied().collect();
        for surface in surfaces {
            self.destroy_surface(event_loop, surface);
        }
    }
}

impl<A: HostApp> Driver<A> {
    #[cfg(target_os = "macos")]
    fn deliver_native_menu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        owner: Option<SurfaceId>,
    ) {
        let host = &mut self.session;
        let active = host.windows.get(&id).and_then(|window| window.active);
        let Some(surface) = owner.or(active) else {
            return;
        };
        if host
            .window_for_surface(surface)
            .or_else(|| host.tab_owners.get(&surface).copied())
            != Some(id)
        {
            return;
        }
        let Some((ui, _)) = host.surfaces.get_mut(&surface) else {
            return;
        };
        // A redraw admits a quiet visible pane, but cannot run an inactive tab.
        // Deliver its command now without changing focus or acquiring a frame.
        ui.pane.input();
        self.app.on_native_menu(surface, ui);
        let publish = ui.store.has_pending_publication(&ui.tree);
        if let Some(window) = live_window(&mut host.windows, id) {
            window.request_redraw();
        }
        if publish {
            self.actions_for_surface(event_loop, id, surface, None, InputResponse::default());
        }
    }

    fn drain_host_events(&mut self, event_loop: &dyn ActiveEventLoop) {
        if let Some(mut events) = self.session.events.take() {
            events.drain(HOST_EVENT_BUDGET, |event| {
                self.handle_host_event(event_loop, event)
            });
            self.session.events = Some(events);
        }
    }

    fn focus_accessible_pane(&mut self, event_loop: &dyn ActiveEventLoop, surface: SurfaceId) {
        let previous = self.session.active_document_context();
        if let Some(dock) = &mut self.session.dock {
            // The pane has already accepted the new target, even on same-pane handoff.
            dock.saved_focus = None;
            if dock.input.blur_splitter(&mut dock.dock) {
                self.sync_splitter_focus();
                self.request_dock_redraw();
            }
        }
        self.change_dock_focus(event_loop, Some(surface));
        self.publish_document_change(previous);
    }

    pub(super) fn dispatch_dock_chrome(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        window_focused: bool,
        request: accesskit::ActionRequest,
    ) {
        let id = HostWindowId::PRIMARY;
        let Some(dock) = &mut self.session.dock else {
            return;
        };
        let Some(action) = dock.published_chrome_action(request.target_node) else {
            return;
        };
        match (action, request.action) {
            (
                super::docking::DockChromeAction::HeaderAction { group, action },
                accesskit::Action::Click,
            ) => {
                self.activate_dock_header(group, action);
            }
            (
                super::docking::DockChromeAction::ToggleEdgeMode { side },
                accesskit::Action::Click,
            ) => {
                let surface = dock.dock.primary_surface();
                if dock.dock.can_change_edge_dock_mode(surface, side)
                    && dock.dock.toggle_edge_dock_mode(surface, side).is_ok()
                {
                    self.request_dock_redraw();
                }
            }
            (super::docking::DockChromeAction::Splitter { id: splitter }, _) => {
                if !window_focused {
                    return;
                }
                let active = self
                    .session
                    .windows
                    .get(&id)
                    .and_then(|window| window.active)
                    .unwrap_or(SurfaceId::ROOT);
                if self.session.surfaces.get(&active).is_some_and(|(ui, _)| {
                    ui.has_active_ime()
                        || ui.tree.layers().paint_order().any(|layer| {
                            matches!(
                                layer.kind,
                                fret_core::behaviors::LayerKind::Menu
                                    | fret_core::behaviors::LayerKind::Modal
                            )
                        })
                }) {
                    return;
                }
                match dock.dispatch_splitter(splitter, &request, &mut self.session.text) {
                    Ok(false) => return,
                    Err(error) => {
                        self.app.on_error(id, &error.to_string());
                        return;
                    }
                    Ok(true) => {}
                }
                self.sync_splitter_focus();
                self.request_dock_redraw();
            }
            (
                super::docking::DockChromeAction::ActivateTab { tabs_node, key },
                accesskit::Action::Click | accesskit::Action::Focus,
            ) => {
                if dock.dock.select_tab(tabs_node, key).is_err() {
                    return;
                }
                if let Some(strip) = dock
                    .presented
                    .as_ref()
                    .and_then(|frame| frame.surface.strip(tabs_node))
                {
                    dock.chrome.ensure_tab_visible(tabs_node, key, strip);
                }
                dock.dismiss_overflow();
                self.finish_dock_tab_activation(event_loop, key);
            }
            (super::docking::DockChromeAction::CloseTab { key }, accesskit::Action::Click) => {
                if let Err(error) = dock.request_interactive_close(key.close_scope()) {
                    self.app.on_error(id, &error.to_string());
                    return;
                }
                dock.dismiss_overflow();
                if let Err(error) = self.approve_dock_closes(event_loop) {
                    self.app.on_error(id, &error.to_string());
                }
                self.request_dock_redraw();
            }
            (
                super::docking::DockChromeAction::ToggleOverflow { tabs_node },
                accesskit::Action::Click,
            ) => {
                if dock.chrome.open_popup_node() == Some(tabs_node) {
                    dock.dismiss_overflow();
                } else if let Some(frame) = dock.presented.as_ref()
                    && let Some(anchor) = frame
                        .surface
                        .strip(tabs_node)
                        .and_then(|strip| strip.overflow_menu)
                        .or_else(|| {
                            frame
                                .surface
                                .layout()
                                .all_tabs()
                                .find(|tabs| tabs.node == tabs_node)
                                .and_then(|tabs| tabs.header_bounds)
                        })
                {
                    dock.chrome.open_popup(tabs_node, anchor);
                    dock.popup_highlight = frame
                        .surface
                        .layout()
                        .all_tabs()
                        .find(|tabs| tabs.node == tabs_node)
                        .and_then(|tabs| {
                            tabs.members
                                .iter()
                                .find(|m| m.visible && m.selected)
                                .or_else(|| tabs.members.iter().find(|m| m.visible))
                                .map(|m| m.key)
                        });
                    dock.reveal_popup_highlight = dock.popup_highlight.is_some();
                }
                self.request_dock_redraw();
            }
            _ => {}
        }
    }

    fn activate_dock_header(&mut self, node: dockspace::NodeId, action: super::HeaderActionId) {
        if !self
            .session
            .dock
            .as_ref()
            .is_some_and(|dock| dock.header_action_visible(node, action))
        {
            return;
        }
        self.app.on_dock_header_action(node, action);
        if let Some(proxy) = &self.session.proxy {
            let _ = proxy.send_event(HostEvent::DockHeaderAction {
                window: HostWindowId::PRIMARY,
                node,
                action,
            });
        }
    }

    pub(super) fn handle_host_event(&mut self, event_loop: &dyn ActiveEventLoop, event: HostEvent) {
        self.flush_continuous_input(event_loop);
        match event {
            // Activation is synchronous. Refresh app-owned chrome after the notification
            // without replaying the callback when the event queue drains.
            HostEvent::DockHeaderAction { window, .. } => {
                if let Some(window) = self.session.windows.get(&window) {
                    window.request_redraw();
                }
            }
            #[cfg(feature = "external-driver")]
            HostEvent::ExternalDriver => {
                if let Some(mut runtime) = self.external_driver.take() {
                    let shutdown = runtime.pump_live(self, event_loop);
                    if shutdown || runtime.stopped() {
                        runtime.release_clock(&mut self.session);
                        if shutdown {
                            self.request_exit(event_loop);
                        }
                    } else {
                        self.external_driver = Some(runtime);
                    }
                }
            }
            HostEvent::Accessibility { window_id, event } => {
                let Some(&id) = self.session.native.get(&window_id) else {
                    return;
                };
                if let AccessEventKind::ActionRequested(request) = &event {
                    #[cfg(feature = "external-driver")]
                    if self.session.driver_denies_input(id) {
                        return;
                    }
                    let blocked = if id == HostWindowId::PRIMARY && self.session.dock.is_some() {
                        if request.target_tree == accesskit::TreeId::ROOT {
                            self.session.modal_blocks_dock_chrome()
                        } else {
                            self.session.modal_blocks_window(id)
                        }
                    } else {
                        self.session.modal_blocks_target(id, None)
                    };
                    if blocked {
                        return;
                    }
                }
                if id == HostWindowId::PRIMARY
                    && let Some(dock) = &mut self.session.dock
                {
                    match event {
                        AccessEventKind::InitialTreeRequested => {
                            dock.a11y.set_active(true);
                        }
                        AccessEventKind::AccessibilityDeactivated => dock.a11y.set_active(false),
                        AccessEventKind::ActionRequested(request) => {
                            if request.target_tree == accesskit::TreeId::ROOT {
                                let focused = self
                                    .session
                                    .windows
                                    .get(&id)
                                    .is_some_and(|window| window.has_focus());
                                self.dispatch_dock_chrome(event_loop, focused, request);
                                return;
                            }
                            let target =
                                dock.published_pane(request.target_tree, &self.session.surfaces);
                            let Some(surface) = target else {
                                return;
                            };
                            if self.session.modal_blocks_target(id, Some(surface)) {
                                return;
                            }
                            let focus = request.action == accesskit::Action::Focus;
                            let host = &mut self.session;
                            let Some(pane) = host
                                .dock
                                .as_ref()
                                .and_then(|dock| dock.a11y.panes.get(&surface))
                            else {
                                return;
                            };
                            let Some((ui, _)) = host.surfaces.get_mut(&surface) else {
                                return;
                            };
                            if !ui.accessibility_action(
                                surface,
                                &mut self.app,
                                &pane.bridge,
                                request,
                            ) {
                                return;
                            }
                            if focus {
                                self.focus_accessible_pane(event_loop, surface);
                            }
                            let host = &mut self.session;
                            let Some(window) = live_window(&mut host.windows, id) else {
                                return;
                            };
                            if host.exiting {
                                return;
                            }
                            if window.active == Some(surface) {
                                self.actions(event_loop, id, None, InputResponse::default());
                            } else if let Some((ui, _)) = host.surfaces.get_mut(&surface) {
                                let commands = drain_actions(
                                    &mut self.app,
                                    (
                                        &mut host.clipboard,
                                        &mut host.on_action,
                                        &mut host.rendering.uploads,
                                    ),
                                    (id, surface),
                                    ui,
                                    None,
                                    &mut InputResponse::default(),
                                    &mut host.text,
                                );
                                self.commands(event_loop, commands);
                            }
                            self.request_dock_redraw();
                        }
                    }
                    return;
                }
                let Some(window) = live_window(&mut self.session.windows, id) else {
                    return;
                };
                match event {
                    AccessEventKind::InitialTreeRequested => {
                        window.set_accessibility_active(true);
                        if let Some(surface) = window.active {
                            self.semantic_flushes.insert(surface, None);
                        }
                    }
                    AccessEventKind::AccessibilityDeactivated => {
                        window.set_accessibility_active(false)
                    }
                    AccessEventKind::ActionRequested(request) => {
                        let Some((surface, ui)) = window.active_surface(&mut self.session.surfaces)
                        else {
                            return;
                        };
                        let caret_changed = !ui.virtual_clock_active()
                            && window.caret_clock.tick(ui, Instant::now());
                        let handled =
                            ui.accessibility_action(surface, &mut self.app, &window.a11y, request);
                        if handled {
                            self.actions(event_loop, id, None, InputResponse::default());
                        } else if caret_changed {
                            window.request_redraw();
                        }
                    }
                }
            }
            HostEvent::Commands(commands) => self.commands(event_loop, commands),
            HostEvent::ResolveClose { plan, decision } => self.close(event_loop, plan, decision),
            HostEvent::GpuDrained(ticket) => self.finish_retirement(ticket),
            #[cfg(feature = "backend-wgpu")]
            HostEvent::GpuError {
                device,
                error,
                lost,
            } => {
                // Terminal callbacks wake the loop. The recovery path also sees losses reported
                // before an event-loop proxy was attached, and handles each device once.
                if !lost
                    && self.session.rendering.gpu.as_ref().is_some_and(|gpu| {
                        !gpu.errors.is_lost() && std::sync::Arc::ptr_eq(&gpu.errors, &device)
                    })
                {
                    self.gpu_error(&error);
                }
            }
        }
    }
}

impl<A: HostApp> Driver<A> {
    fn poll_gamepads(&mut self, event_loop: &dyn ActiveEventLoop) -> Option<Instant> {
        let (surface, mut backend) = self.session.gamepads.take()?;
        let owner = self.session.window_for_surface(surface);
        let active = |host: &HostSession| {
            owner.filter(|id| {
                host.windows
                    .get(id)
                    .is_some_and(|window| !window.retiring && window.active == Some(surface))
            })
        };
        let focused = active(&self.session).is_some_and(|id| {
            #[cfg(feature = "external-driver")]
            if self.session.driver_denies_input(id) {
                return false;
            }
            let window = &self.session.windows[&id];
            window.has_focus()
                && !window.occluded
                && !self.session.modal_blocks_target(id, Some(surface))
        });
        backend.focus(focused);
        backend.poll(|event| {
            #[cfg(feature = "external-driver")]
            if owner.is_some_and(|id| self.session.driver_denies_input(id)) {
                return;
            }
            let Some(ui) = self.session.surface_mut(surface) else {
                return;
            };
            let root = ui.root;
            let input = event.apply_to(&mut ui.tree, root);
            // An earlier button in this batch may have switched tabs or closed the window.
            let Some(window) = active(&self.session) else {
                return;
            };
            if let Some(input) = input {
                self.dispatch(event_loop, window, input);
            } else {
                self.session.windows[&window].request_redraw();
            }
        });
        let next = backend.poll_deadline(Instant::now());
        self.session.gamepads = Some((surface, backend));
        next
    }
}

impl<A: HostApp> ApplicationHandler for Driver<A> {
    fn new_events(&mut self, event_loop: &dyn ActiveEventLoop, cause: StartCause) {
        if let StartCause::ResumeTimeReached {
            start,
            requested_resume,
        } = cause
            && requested_resume > start
        {
            self.wait_pacer
                .observe(requested_resume - start, start.elapsed());
        }
        #[cfg(target_os = "macos")]
        let _menu_scope = fret_platform_macos::MacOsPopup::defer_tracking();
        #[cfg(target_os = "macos")]
        if cause == StartCause::Init
            && let Some(menus) = &self.session.macos_menus
        {
            // winit has now installed its default main menu.
            let proxy = event_loop.create_proxy();
            menus.launch(move || proxy.wake_up());
        }
        if self
            .session
            .events
            .as_mut()
            .is_some_and(super::HostEventReceiver::start_tick)
        {
            self.drain_host_events(event_loop);
        }
    }

    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        #[cfg(target_os = "macos")]
        let _menu_scope = fret_platform_macos::MacOsPopup::defer_tracking();
        if self.session.fatal.is_some() || self.session.windows.contains_key(&HostWindowId::PRIMARY)
        {
            return;
        }
        if let Err(error) = self.open_startup_windows(event_loop) {
            self.session.fatal = Some(error);
            event_loop.exit();
        }
    }

    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        #[cfg(target_os = "macos")]
        let _menu_scope = fret_platform_macos::MacOsPopup::defer_tracking();
        #[cfg(target_os = "windows")]
        self.session.modal_redraw.dispatch_due();
        self.drain_host_events(event_loop);
        #[cfg(target_os = "macos")]
        if let Some(menus) = &self.session.macos_menus {
            let (target, command) = menus.pump();
            if let Some((id, owner)) = target {
                self.deliver_native_menu(event_loop, id, owner);
            }
            if let Some(command) = command {
                self.commands(event_loop, vec![command]);
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        native: WindowId,
        event: WindowEvent,
    ) {
        #[cfg(target_os = "macos")]
        let _menu_scope = fret_platform_macos::MacOsPopup::defer_tracking();
        // A blur and refocus can both arrive before the next about_to_wait.
        if matches!(event, WindowEvent::Focused(false))
            && let Some((surface, backend)) = &mut self.session.gamepads
            && let Some(window) = self.session.native.get(&native)
            && self
                .session
                .windows
                .get(window)
                .is_some_and(|w| w.active == Some(*surface))
        {
            backend.focus(false);
        }
        self.route_window_event(event_loop, native, event);
    }

    fn device_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        device: Option<DeviceId>,
        event: DeviceEvent,
    ) {
        #[cfg(target_os = "macos")]
        let _menu_scope = fret_platform_macos::MacOsPopup::defer_tracking();
        self.flush_wheel(event_loop);
        #[cfg(target_os = "windows")]
        self.drain_all_windows_ime(event_loop);
        self.route_device_event(event_loop, device, event);
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        #[cfg(target_os = "macos")]
        let _menu_scope = fret_platform_macos::MacOsPopup::defer_tracking();
        self.flush_continuous_input(event_loop);
        #[cfg(target_os = "macos")]
        {
            let mut ids = std::mem::take(&mut self.window_ids);
            ids.extend(self.session.windows.keys().copied());
            for id in ids.drain(..) {
                self.drain_appkit(event_loop, id);
            }
            self.window_ids = ids;
        }
        #[cfg(target_os = "windows")]
        self.drain_all_windows_ime(event_loop);
        let now = Instant::now();
        #[cfg(all(target_os = "macos", feature = "backend-cpu"))]
        let cpu_idle_purge: Option<Instant> = {
            let mut next: Option<Instant> = None;
            for window in self.session.windows.values_mut() {
                if !window.retiring
                    && let Some(cpu) = &mut window.cpu
                {
                    cpu.mark_idle_purgeable(now);
                    if let Some(deadline) = cpu.next_idle_purge_deadline() {
                        next = Some(next.map_or(deadline, |cur| cur.min(deadline)));
                    }
                }
            }
            next
        };
        #[cfg(not(all(target_os = "macos", feature = "backend-cpu")))]
        let cpu_idle_purge: Option<Instant> = None;
        self.refresh_popup_work_areas(event_loop, now);
        let gamepad_poll = self.poll_gamepads(event_loop);
        // Native viewport placement can change without invalidating the presented frame.
        if let Some(version) = self.session.dock_durable_version()
            && self.app.wants_workspace_snapshot(version)
        {
            match self.session.snapshot_workspace() {
                Ok(json) => self.app.workspace_snapshot(json),
                Err(error) => self.app.on_error(HostWindowId::PRIMARY, &error.to_string()),
            }
        }
        self.wait(event_loop);
        if self
            .session
            .events
            .as_mut()
            .is_some_and(super::HostEventReceiver::finish_tick)
        {
            // Poll after winit has dispatched native messages. On Windows, a posted
            // proxy wake here would take priority over pending input and paint messages.
            event_loop.set_control_flow(ControlFlow::Poll);
        }
        if let Some(next) = self
            .popup_work_area_check
            .into_iter()
            .chain(gamepad_poll)
            .chain(cpu_idle_purge)
            .min()
        {
            match event_loop.control_flow() {
                ControlFlow::Wait => event_loop.set_control_flow(ControlFlow::WaitUntil(next)),
                ControlFlow::WaitUntil(deadline) if next < deadline => {
                    event_loop.set_control_flow(ControlFlow::WaitUntil(next));
                }
                _ => {}
            }
        }
        // Last operation in the handler. AppKit tracks on a later default-mode
        // run-loop turn, after winit has released its ApplicationHandler borrow.
        #[cfg(target_os = "macos")]
        if let Some(menus) = &self.session.macos_menus {
            menus.schedule();
        }
    }
}

#[cfg(test)]
#[path = "test_support/native_shutdown.rs"]
pub(in crate::session) mod native_shutdown;

#[cfg(test)]
mod splitter_actions;

#[cfg(test)]
mod publication_fixture;

#[cfg(test)]
mod publication_tests {
    use fret_core::{ChangeSource, EditMode, EditPhase, text::TextLayoutCache};
    use fret_data::{UiValue, runtime::MountedBundle};

    use super::publication_fixture::{
        PublicationFixture, entries, publication_fixture, queue_edit,
    };
    use super::*;

    #[test]
    fn rejected_terminal_retries_or_cancels_on_destroy_with_the_delivered_begin_identity() {
        struct TerminalApp {
            mount: MountedBundle,
            actions: Vec<PublishedAction>,
            changes: usize,
            errors: usize,
        }

        impl HostApp for TerminalApp {
            fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
                std::iter::once(&mut self.mount)
            }

            fn flush_surface_mounts(
                &mut self,
                _: SurfaceId,
                runtime: &mut fret_base::UiSurfaceRuntime<'_>,
            ) -> Result<(), fret_data::BlueprintError> {
                runtime.flush_with_mount_deltas([&mut self.mount], |_, _, _, _| self.changes += 1)
            }

            fn unhandled_published_action(&mut self, _: SurfaceId, action: PublishedAction) {
                self.actions.push(action);
            }

            fn on_error(&mut self, _: HostWindowId, _: &str) {
                self.errors += 1;
            }
        }

        for (terminal, destroy) in [
            (EditPhase::Commit, false),
            (EditPhase::Cancel, false),
            (EditPhase::Commit, true),
        ] {
            let PublicationFixture {
                mut ui,
                mount,
                source,
                host_path,
                rows,
                local,
            } = publication_fixture();
            let mut app = TerminalApp {
                mount,
                actions: Vec::new(),
                changes: 0,
                errors: 0,
            };
            let mut clipboard = ClipboardService::default();
            let mut text = TextLayoutCache::new();
            let mut deliver = |ui: &mut HostedSurface, app: &mut TerminalApp| {
                let mut response = InputResponse::default();
                drain_actions(
                    app,
                    &mut clipboard,
                    (HostWindowId::PRIMARY, SurfaceId::ROOT),
                    ui,
                    None,
                    &mut response,
                    &mut text,
                );
                response.suppressed
            };
            let emit = |ui: &mut HostedSurface, phase, value| {
                ui.tree.emit_path_edit(
                    source,
                    host_path,
                    EditMode::RelativeDelta(value),
                    phase,
                    ChangeSource::Mouse,
                );
            };
            emit(&mut ui, EditPhase::Begin, 0.0);
            assert!(!deliver(&mut ui, &mut app));
            let initial = &app.actions[0];
            let tx = crate::driver_core::edit_transaction(initial).unwrap();
            let occupant = initial.occupant;
            assert_eq!(initial.edit_phase(), Some(EditPhase::Begin));
            let changes = app.changes;

            assert!(ui.store.set(rows, entries(true)));
            queue_edit(&mut ui, source, local, true.into());
            emit(
                &mut ui,
                terminal,
                if terminal == EditPhase::Commit {
                    2.5
                } else {
                    0.0
                },
            );
            assert!(deliver(&mut ui, &mut app));
            assert_eq!(
                (app.actions.len(), app.errors, app.changes),
                (1, 1, changes)
            );
            assert_eq!(ui.store.get(local), Some(&UiValue::Bool(false)));

            if destroy {
                let mut surfaces =
                    Surfaces::from([(SurfaceId::ROOT, (Box::new(ui), KeepLifecycle::Destroy))]);
                assert!(
                    suspend_surface(
                        &mut app,
                        &mut clipboard,
                        &mut surfaces,
                        (HostWindowId::PRIMARY, SurfaceId::ROOT),
                        &mut text,
                    )
                    .is_empty()
                );
                assert!(surfaces.is_empty());
                assert_eq!(app.errors, 2);
            } else {
                assert!(ui.store.set(rows, entries(false)));
                assert!(!deliver(&mut ui, &mut app));
                assert!(!deliver(&mut ui, &mut app));
                assert!(ui.delivered_edits.is_empty());
            }
            assert_eq!(app.actions.len(), 2);
            let expected = if destroy { EditPhase::Cancel } else { terminal };
            assert_eq!(app.actions[1].edit_phase(), Some(expected));
            assert_eq!(
                crate::driver_core::edit_transaction(&app.actions[1]),
                Some(tx)
            );
            assert_eq!(app.actions[1].occupant, occupant);
        }
    }
}

#[cfg(test)]
mod workspace_tests {
    use fret_core::{NodeKind, NodeStyle, UiTree};

    use super::*;

    fn surface() -> HostedSurface {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    }

    #[test]
    fn modal_input_allows_only_the_owner_pane_and_owned_native_popups() {
        let owner = HostWindowId::PRIMARY;
        let background = HostWindowId(2);
        let parent = HostWindowId(3);
        let child = HostWindowId(4);
        let sibling_popup = HostWindowId(5);
        let sibling_child = HostWindowId(6);
        let unrelated_popup = HostWindowId(7);
        let retired_parent = HostWindowId(8);
        let orphan = HostWindowId(9);
        let pane = SurfaceId(7);
        let other_pane = SurfaceId(8);
        let lock = ModalInputLock {
            window: owner,
            pane: Some(pane),
        };
        let popups = |id| match id {
            id if id == parent => Some((owner, pane)),
            id if id == child => Some((parent, SurfaceId(9))),
            id if id == sibling_popup => Some((owner, other_pane)),
            id if id == sibling_child => Some((sibling_popup, SurfaceId(10))),
            id if id == unrelated_popup => Some((background, SurfaceId(11))),
            id if id == orphan => Some((retired_parent, SurfaceId(12))),
            _ => None,
        };
        for id in [owner, parent, child] {
            assert!(!lock.blocks_window(id, popups));
        }
        for id in [
            background,
            sibling_popup,
            sibling_child,
            unrelated_popup,
            orphan,
        ] {
            assert!(lock.blocks_window(id, popups));
        }
        assert!(!lock.blocks_pane(child, Some(other_pane)));
        assert!(lock.blocks_pane(owner, Some(other_pane)));
        assert!(lock.blocks_pane(owner, None));
        assert!(!lock.blocks_pane(owner, Some(pane)));
    }

    #[test]
    fn modal_routing_requires_live_credentials_at_every_popup_hop() {
        use crate::session::popup::{NativePopupHop, authorizes_popup_hop, popup_opener};
        use fret_core::behaviors::{Layer, LayerKind};
        use fret_render::Rect;

        let m = HostWindowId::PRIMARY;
        let p = HostWindowId(2);
        let q = HostWindowId(3);
        let sibling = HostWindowId(4);
        let pane = SurfaceId(7);
        let lock = ModalInputLock {
            window: m,
            pane: Some(pane),
        };
        let [mut modal_ui, mut parent_ui, child_ui, sibling_ui] =
            std::array::from_fn(|_| surface());
        let modal = modal_ui.tree.spawn(NodeKind::Box, NodeStyle::default());
        let opener = modal_ui
            .tree
            .spawn_child(modal, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let background = modal_ui
            .tree
            .spawn_child(modal_ui.root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let layout = |tree: &mut UiTree, node| {
            tree.node_mut(node)
                .unwrap()
                .set_bounds(Rect::new(0.0, 0.0, 80.0, 40.0))
                .unwrap();
        };
        for node in [modal_ui.root, modal, opener, background] {
            layout(&mut modal_ui.tree, node);
        }
        layout(&mut parent_ui.tree, parent_ui.root);
        let credential = |window, child: &HostedSurface, parent: &HostedSurface, node| {
            let mut edge = NativePopupHop::new(window, child, popup_opener(parent, node).unwrap());
            edge.presentation = edge.presentation.with_presented(true);
            edge
        };
        let sibling_edge = credential(sibling, &sibling_ui, &modal_ui, background);
        assert!(authorizes_popup_hop(
            sibling_edge,
            sibling,
            &sibling_ui,
            &modal_ui
        ));
        modal_ui
            .tree
            .open_presentation(fret_core::behaviors::OpenPresentation::surface(
                modal_ui.root,
                Layer::new(modal, LayerKind::Modal),
            ))
            .unwrap();

        let p_edge = credential(p, &parent_ui, &modal_ui, opener);
        let q_edge = credential(q, &child_ui, &parent_ui, parent_ui.root);
        let blocked = |window, modal_ui: &HostedSurface, p_edge, q_edge| {
            lock.blocks_window(window, |hop| {
                let (edge, owner, surface, child, parent) = match hop {
                    hop if hop == p => (p_edge, m, pane, &parent_ui, modal_ui),
                    hop if hop == q => (q_edge, p, SurfaceId(8), &child_ui, &parent_ui),
                    hop if hop == sibling => (sibling_edge, m, pane, &sibling_ui, modal_ui),
                    _ => return None,
                };
                authorizes_popup_hop(edge, hop, child, parent).then_some((owner, surface))
            })
        };
        assert!(!blocked(p, &modal_ui, p_edge, q_edge));
        assert!(!blocked(q, &modal_ui, p_edge, q_edge));
        assert!(blocked(sibling, &modal_ui, p_edge, q_edge));

        let mut stale = p_edge;
        let hop = stale.presentation;
        stale.presentation = fret_core::behaviors::PopupHopCredential::new(
            hop.presented(),
            hop.tree(),
            hop.surface_root(),
            hop.logical_opener(),
            p.0 - 1,
        );
        assert!(blocked(q, &modal_ui, stale, q_edge));
        let mut unpresented = q_edge;
        unpresented.presentation = unpresented.presentation.with_presented(false);
        assert!(blocked(q, &modal_ui, p_edge, unpresented));
        let mut wrong_surface = q_edge;
        let hop = wrong_surface.presentation;
        wrong_surface.presentation = fret_core::behaviors::PopupHopCredential::new(
            hop.presented(),
            parent_ui.tree.id(),
            hop.surface_root(),
            hop.logical_opener(),
            hop.opening_generation(),
        );
        assert!(blocked(q, &modal_ui, p_edge, wrong_surface));

        modal_ui.tree.retire_occupant(opener).unwrap();
        let replacement = modal_ui.tree.occupant_id(opener).unwrap();
        assert_ne!(
            replacement.epoch(),
            p_edge.presentation.logical_opener().epoch()
        );
        assert!(blocked(q, &modal_ui, p_edge, q_edge));
        let reissued = credential(p, &parent_ui, &modal_ui, opener);
        assert!(!blocked(q, &modal_ui, reissued, q_edge));
    }

    #[test]
    fn deepest_authorized_modal_owns_input_until_it_closes() {
        use crate::session::popup::{NativePopupHop, authorizes_popup_hop, popup_opener};
        use fret_core::behaviors::{Layer, LayerKind};
        use fret_render::Rect;

        let [parent, popup, inner, sibling] = [1, 2, 3, 4].map(HostWindowId);
        let locks =
            [parent, popup, inner, sibling].map(|window| ModalInputLock { window, pane: None });
        let [mut parent_ui, popup_ui, mut inner_ui, mut sibling_ui] = std::array::from_fn(|_| {
            let mut ui = surface();
            ui.tree
                .node_mut(ui.root)
                .unwrap()
                .set_bounds(Rect::new(0.0, 0.0, 80.0, 40.0))
                .unwrap();
            ui
        });
        let open = |ui: &mut HostedSurface| {
            let modal = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
            ui.tree
                .node_mut(modal)
                .unwrap()
                .set_bounds(Rect::new(0.0, 0.0, 80.0, 40.0))
                .unwrap();
            ui.tree
                .open_presentation(fret_core::behaviors::OpenPresentation::surface(
                    ui.root,
                    Layer::new(modal, LayerKind::Modal),
                ))
                .unwrap();
            modal
        };
        let outer_modal = open(&mut parent_ui);
        let issue = |id, child: &HostedSurface, owner: &HostedSurface, anchor| {
            let mut edge = NativePopupHop::new(id, child, popup_opener(owner, anchor).unwrap());
            edge.presentation = edge.presentation.with_presented(true);
            edge
        };
        let popup_hop = issue(popup, &popup_ui, &parent_ui, outer_modal);
        let inner_hop = issue(inner, &inner_ui, &popup_ui, popup_ui.root);
        let sibling_hop = issue(sibling, &sibling_ui, &popup_ui, popup_ui.root);
        let winner = |inner_ui: &HostedSurface, sibling_ui: &HostedSurface| {
            let authorized = |id| {
                let (hop, child, owner, parent_id) = match id {
                    id if id == popup => (popup_hop, &popup_ui, &parent_ui, parent),
                    id if id == inner => (inner_hop, inner_ui, &popup_ui, popup),
                    id if id == sibling => (sibling_hop, sibling_ui, &popup_ui, popup),
                    _ => return None,
                };
                authorizes_popup_hop(hop, id, child, owner).then_some((parent_id, SurfaceId::ROOT))
            };
            let candidates = locks
                .into_iter()
                .zip([&parent_ui, &popup_ui, inner_ui, sibling_ui])
                .filter_map(|(lock, ui)| {
                    let modal = ui.tree.active_modal_for(ui.root, ui.root)?;
                    Some((lock, ui.tree.layer_open_generation(modal.root)?))
                });
            let lock = locks[0].innermost(candidates, authorized);
            for id in [parent, popup, inner, sibling] {
                assert_eq!(
                    lock.blocks_window(id, authorized),
                    lock.window != parent && lock.window != id
                );
            }
            lock.window
        };

        assert_eq!(winner(&inner_ui, &sibling_ui), parent);
        let inner_modal = open(&mut inner_ui);
        assert_eq!(winner(&inner_ui, &sibling_ui), inner);
        let sibling_modal = open(&mut sibling_ui);
        assert_eq!(winner(&inner_ui, &sibling_ui), sibling);
        assert!(sibling_ui.tree.close_layer(sibling_modal));
        assert_eq!(winner(&inner_ui, &sibling_ui), inner);
        assert!(inner_ui.tree.close_layer(inner_modal));
        assert_eq!(winner(&inner_ui, &sibling_ui), parent);
    }
}
