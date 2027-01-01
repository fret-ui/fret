//! Texture wakes, semantic flushes and event loop deadlines.

use super::*;
use crate::session::{driver::input::RawReleaseWait, window::PLATFORM_RETRY_DELAY};
use winit::event_loop::ControlFlow;

impl HostSession {
    pub(in crate::session::driver) fn wake_texture_consumers(&mut self) {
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

pub(in crate::session::driver) fn window_control_timer(
    id: HostWindowId,
    active: Option<SurfaceId>,
    dock: Option<&crate::session::docking::DockContainer>,
    surfaces: &crate::session::Surfaces,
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
            visible.filter_map(|pane| surface(dock.surface(pane.item()))),
            now,
        )
    } else {
        control_timer_redraw(active.and_then(surface), now)
    }
}

pub(super) fn control_timer_redraw<'a>(
    surfaces: impl IntoIterator<Item = &'a HostedSurface>,
    now: Instant,
) -> (bool, Option<Instant>) {
    let mut continuous = false;
    let next = surfaces
        .into_iter()
        .filter_map(|ui| {
            let demand = ui.wake_demand(ui.control_clock_ns(now)).demand();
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

pub(super) fn flush_surface_semantics(
    surface: SurfaceId,
    ui: &mut HostedSurface,
    app: &mut impl HostApp,
    text: &mut TextLayoutCache,
) -> Result<bool, HostError> {
    ui.flush_mounts_with_app(surface, None, text, app)?;
    Ok(ui.tree.has_dirty_visuals())
}

impl<A: HostApp> Driver<A> {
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

    pub(in crate::session::driver) fn wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.flush_continuous_input(event_loop);
        self.resolve_exit(event_loop);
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
            let blocked = self.session.ime_input_denied(id)
                || modal.is_some_and(|lock| lock.blocks_target(&self.session, id, window.active));
            blocked.then_some(id)
        }));
        if self
            .session
            .dock
            .as_ref()
            .is_some_and(|dock| dock.a11y.publish_on_wait(dock_semantics_changed))
        {
            self.publish_dock_accessibility(now);
        }
        let host = &mut self.session;
        let mut a11y_deadline = host
            .dock
            .as_mut()
            .and_then(|dock| dock.a11y.take_deadline(now));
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
            let mut ui = window
                .active
                .and_then(|surface| host.surfaces.get_mut(&surface).map(|(ui, _)| ui.as_mut()));
            if blocked_ime.contains(&id) {
                window.cancel_ime_session(ui.as_deref_mut());
            } else {
                window.validate_ime_session(ui.as_deref_mut());
            }
            window.finish_ime_event_batch(ui, &mut self.app, &mut host.text);
            if !window.retiring {
                retry_platform_release |= window.ime_disable_pending();
            }
        }
        blocked_ime.clear();
        self.window_ids = blocked_ime;
        #[cfg(feature = "backend-wgpu")]
        if self.session.gpu_warmup.is_some()
            && let Err(error) = self.session.advance_gpu_startup(event_loop, Instant::now())
        {
            self.session.fatal = Some(error);
            self.force_shutdown(event_loop);
        }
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
            .into_iter()
            .chain(
                self.session
                    .gpu_warmup
                    .as_ref()
                    .map(|warmup| warmup.deadline),
            )
            .min()
            .filter(|_| !self.session.exiting && !self.session.rendering.gpu_suspended);
        #[cfg(not(feature = "backend-wgpu"))]
        let gpu_retry = None;
        let mut frame_deadline = self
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
                    frame_deadline = frame_deadline.into_iter().chain(Some(sim)).min();
                }
            }
            frame_deadline = frame_deadline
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
                    frame_deadline = frame_deadline.into_iter().chain(Some(at)).min();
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
            let wake = frame_deadline
                .map(|at| now + self.wait_pacer.wait_for(at.saturating_duration_since(now)));
            crate::session::window::wait_until(
                event_loop,
                now,
                deadline.into_iter().chain(wake).min(),
            );
        }
    }

    #[cfg(feature = "backend-wgpu")]
    pub(super) fn drain_timer_frames(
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
