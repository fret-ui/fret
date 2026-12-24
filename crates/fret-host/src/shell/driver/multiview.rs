use std::time::Instant;

use dockspace::{
    DesktopDragInput, DockEffect, DockEvent, EdgeInsets, LogicalRect, LogicalSize, PhysicalRect,
    ScaleFactor, SurfaceId as DockSurfaceId, SurfaceKind, ViewportCoordinateSpace,
    ViewportPlacement, ViewportSnapshot, ViewportWindowState,
};
use fret_core::InputResponse;
use fret_dockspace::native::{native_pane, standalone_item};
use winit::{
    event_loop::ActiveEventLoop,
    window::{WindowAttributes, WindowLevel},
};

use super::super::docking::{
    DOCK_SURFACE,
    native_dock::{
        DockWindowBinding, NativeDock, apply_bounds, client_bounds, desktop_cursor, monitors,
        move_preview, outer_bounds, platform_coordinate_space, resolve_placement, restore_bounds,
    },
};
use super::super::window::{
    PlatformWindowSeam, WindowOptions, live_window, native_drop_target, window_attributes,
};
use super::super::{HostApp, HostCommand, HostError, HostSession};
use super::Driver;
use crate::{HostWindowId, SurfaceId};

fn popout_config(
    primary: &crate::HostConfig,
    titlebar: Option<&crate::PopoutTitlebar>,
) -> crate::HostConfig {
    let mut config = primary.clone();
    config.client_titlebar = titlebar.is_some_and(|bar| bar.height() > 0.);
    config.decorations = !config.client_titlebar || cfg!(target_os = "macos");
    config.position = None;
    config
}

impl<A: HostApp> Driver<A> {
    pub(super) fn restore_dock_windows(&mut self, event_loop: &dyn ActiveEventLoop) {
        let Some(dock) = &self.session.dock else {
            return;
        };
        for surface in dock.dock.to_layout().surfaces.into_iter().skip(1) {
            if let Err(error) = self.open_dock_window(
                event_loop,
                surface.id,
                surface.viewport_placement,
                surface.main.as_ref().and_then(|root| root.title.as_deref()),
                false,
            ) {
                self.recover_dock_window(event_loop, surface.id, error);
            }
        }
    }

    pub(super) fn tear_out_dock_pane(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: SurfaceId,
    ) -> Result<(), HostError> {
        self.session.check_pane_transfer(surface)?;
        let dock = self.session.dock.as_mut().ok_or(HostError::Dock)?;
        let item = dock.bound_item(surface).ok_or(HostError::Dock)?;
        let location = dock
            .dock
            .item_location(item)
            .ok_or(HostError::MissingSurface(surface))?;
        if location.surface != DOCK_SURFACE {
            return Err(HostError::SurfaceAlreadyPresented(surface));
        }
        let source = native_pane(&dock.dock, item).ok_or(HostError::Dock)?;
        dock.dock.pop_out(
            source,
            None,
            self.app.pane_title(surface).map(str::to_owned),
        )?;
        self.run_dock_effects(event_loop, Vec::new());
        Ok(())
    }

    fn open_dock_window(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        dock_surface: DockSurfaceId,
        placement: Option<ViewportPlacement>,
        title: Option<&str>,
        activate: bool,
    ) -> Result<(), HostError> {
        let host = &mut self.session;
        if host.exiting || host.exit_pending.is_some() {
            return Err(HostError::SessionClosing);
        }
        let dock = host.dock.as_ref().ok_or(HostError::Dock)?;
        if dock.native.window(dock_surface).is_some() {
            return Ok(());
        }
        if dock.dock.surface_kind(dock_surface) != Some(SurfaceKind::PopOut) {
            return Ok(());
        }
        let layout = dock.dock.to_layout();
        let surface = layout
            .surfaces
            .iter()
            .find(|surface| surface.id == dock_surface)
            .ok_or(HostError::Dock)?;
        let item = standalone_item(&dock.dock, surface).ok_or(HostError::Dock)?;
        let surface = dock.surface(item);
        host.restore_surface(&mut self.app, surface)?;
        let primary = host
            .windows
            .get(&HostWindowId::PRIMARY)
            .ok_or(HostError::WindowUnavailable(HostWindowId::PRIMARY))?;
        let work_areas = monitors(host, primary.window.as_ref());
        let target_scale = primary.window.scale_factor();
        let resolved = placement.and_then(|p| resolve_placement(p, &work_areas, target_scale));
        let titlebar = self
            .app
            .popout_titlebar(surface)
            .filter(|bar| bar.height() > 0.);
        let mut config = popout_config(&host.config, titlebar.as_ref());
        config.title = title
            .or_else(|| self.app.pane_title(surface))
            .filter(|title| !title.contains('\0'))
            .unwrap_or(&host.config.title)
            .into();
        let mut attributes = window_attributes(&config).with_active(false);
        if let Some(frame) = resolved {
            attributes = apply_bounds(attributes, frame.bounds, frame.monitor_index.is_some());
        }
        let id = HostWindowId(host.next_window);
        host.next_window += 1;
        host.open_with_setup(
            event_loop,
            id,
            attributes,
            WindowOptions::from(&config),
            |window| {
                if let Some(bar) = titlebar {
                    let live = crate::session::LivePopoutTitlebar::default();
                    live.publish(
                        Some(bar),
                        window.coordinates.pixels,
                        window.coordinates.dpi(),
                    );
                    #[cfg(target_os = "windows")]
                    match self
                        .app
                        .install_popout_hit_test(id, window.window.as_ref(), live.clone())
                    {
                        Ok(registration) => window.popout_hook = registration,
                        Err(error) => self.app.on_error(id, &error),
                    }
                    window.popout_titlebar = Some(live);
                }
            },
        )?;
        let window = host
            .windows
            .get_mut(&id)
            .ok_or(HostError::WindowUnavailable(id))?;
        if let Some(frame) = resolved.filter(|r| r.monitor_index.is_some()) {
            restore_bounds(window.window.as_ref(), frame.bounds);
        }
        if resolved.is_some_and(|frame| frame.state == ViewportWindowState::Maximized) {
            window.window.set_maximized(true);
        }
        window.pending = Some(surface);
        let (ui, _) = host
            .surfaces
            .get_mut(&surface)
            .ok_or(HostError::MissingSurface(surface))?;
        #[cfg(feature = "devtools")]
        ui.inspector.clear_batches(&mut ui.tree, ui.root);
        let mut binding = DockWindowBinding::staging(dock_surface, ui.paint_identity(surface));
        binding.activate = activate;
        host.dock
            .as_mut()
            .ok_or(HostError::Dock)?
            .native
            .windows
            .insert(id, binding);
        window.request_redraw();
        if activate {
            self.retire_transfer_input(event_loop, HostWindowId::PRIMARY, surface);
            self.sync_popups(event_loop, HostWindowId::PRIMARY);
        }
        self.request_dock_redraw();
        Ok(())
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn accept_dock_window_frame(
        &mut self,
        id: HostWindowId,
        surface: SurfaceId,
    ) -> Result<bool, HostError> {
        let host = &mut self.session;
        let Some(dock) = &mut host.dock else {
            return Ok(false);
        };
        if dock.native.route_is_live(id) {
            return Ok(false);
        }
        let item = dock.bound_item(surface).ok_or(HostError::Dock)?;
        let Some(binding) = dock.native.windows.get_mut(&id) else {
            return Err(HostError::Dock);
        };
        let window = host
            .windows
            .get(&id)
            .ok_or(HostError::WindowUnavailable(id))?;
        let owns_pane = dock
            .dock
            .item_location(item)
            .is_some_and(|location| location.surface == binding.surface);
        if !owns_pane
            || window.pending != Some(surface)
            || !window
                .extracted
                .is_some_and(|presented| binding.admit(presented))
        {
            return Err(HostError::Dock);
        }
        let activate = binding.activate;
        host.record_dock_window_placement(id);
        Ok(activate)
    }

    pub(super) fn dock_native_pane(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: SurfaceId,
    ) -> Result<(), HostError> {
        self.session.check_pane_transfer(surface)?;
        let previous = self.session.active_document_context();
        self.session
            .dock
            .as_mut()
            .ok_or(HostError::Dock)?
            .dock_back(surface)?;
        self.run_dock_effects(event_loop, Vec::new());
        if let Some(primary) = live_window(&mut self.session.windows, HostWindowId::PRIMARY) {
            primary.activate();
        }
        self.publish_document_change(previous);
        self.request_dock_redraw();
        Ok(())
    }

    fn retire_transfer_input(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        surface: SurfaceId,
    ) {
        if id == HostWindowId::PRIMARY {
            self.cancel_pane_captures(event_loop, surface);
        }
        self.settle_surface_drag(event_loop, surface);
        let host = &mut self.session;
        if let Some((ui, _)) = host.surfaces.get_mut(&surface) {
            #[cfg(feature = "devtools")]
            ui.inspector.clear_batches(&mut ui.tree, ui.root);
            ui.tree.suspend_input_for_window_transfer(ui.root);
            ui.active_touches.clear();
        }
        if let Some(window) = live_window(&mut host.windows, id)
            && window.active == Some(surface)
        {
            window.show(
                None,
                &mut host.surfaces,
                (&mut host.pointer_lock, id),
                Instant::now(),
            );
        }
        self.actions_for_surface(event_loop, id, surface, None, InputResponse::default());
    }

    pub(super) fn recover_dock_window_frame(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
    ) -> bool {
        let Some(dock) = &self.session.dock else {
            return false;
        };
        let Some(binding) = dock
            .native
            .binding(id)
            .filter(|_| !dock.native.route_is_live(id))
        else {
            return false;
        };
        self.recover_dock_window(event_loop, binding.surface, HostError::Dock);
        true
    }

    fn recover_dock_window(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: DockSurfaceId,
        error: HostError,
    ) {
        self.app.on_error(HostWindowId::PRIMARY, &error.to_string());
        if let Some(dock) = &mut self.session.dock
            && dock.dock.surface_kind(surface) == Some(SurfaceKind::PopOut)
        {
            if let Err(error) = dock.dock.recover_surface_to_primary(surface) {
                self.app.on_error(HostWindowId::PRIMARY, &error.to_string());
            }
            self.run_dock_effects(event_loop, Vec::new());
            self.request_dock_redraw();
        }
    }

    pub(super) fn window_destroyed(&mut self, event_loop: &dyn ActiveEventLoop, id: HostWindowId) {
        let Some(window) = self.session.windows.get_mut(&id) else {
            return;
        };
        window.invalidate_popout();
        window.popout_hook = None;
        if window.retiring {
            return;
        }
        self.session.revoke_window_close(id);
        self.session.pointer_lock.forget_destroyed_window(id);
        if self.close_popup_at(event_loop, id) {
            return;
        }
        if !self
            .session
            .windows
            .iter()
            .any(|(&other, window)| other != id && !window.retiring && window.popup.is_none())
        {
            self.force_shutdown(event_loop);
            return;
        }
        let surface = self
            .session
            .dock
            .as_ref()
            .and_then(|dock| dock.native.binding(id))
            .map(|binding| binding.surface);
        if let Some(surface) = surface {
            self.recover_dock_window(event_loop, surface, HostError::WindowUnavailable(id));
        } else {
            let surfaces = self.session.window_surfaces(id);
            let close = self.make_close_plan(id, surfaces);
            self.finish_window_closes(event_loop, vec![close]);
        }
    }

    pub(super) fn run_dock_effects(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        effects: Vec<DockEffect>,
    ) {
        let Some(dock) = &mut self.session.dock else {
            return;
        };
        dock.native.effects.extend(effects);
        dock.dock.drain_effects_into(&mut dock.native.effect_buffer);
        dock.native
            .effects
            .extend(dock.native.effect_buffer.drain(..));
        dock.dock.drain_events_into(&mut dock.native.event_buffer);
        for event in dock.native.event_buffer.drain(..) {
            match event {
                // The presented action rectangles survive a pure stacking change.
                DockEvent::FloatingRaised {
                    surface: DOCK_SURFACE,
                    ..
                } => {}
                DockEvent::FloatingUpdated {
                    surface: DOCK_SURFACE,
                    ..
                } => {
                    dock.titles.clear_hover();
                }
                _ => continue,
            }
            if let Some(window) = self.session.windows.get(&HostWindowId::PRIMARY) {
                window.request_redraw();
            }
        }
        if dock.native.draining {
            return;
        }
        dock.native.draining = true;
        while let Some(effect) = self
            .session
            .dock
            .as_mut()
            .and_then(|dock| dock.native.effects.pop_front())
        {
            match effect {
                DockEffect::OpenSurface {
                    surface,
                    placement,
                    title,
                } => {
                    if let Err(error) = self.open_dock_window(
                        event_loop,
                        surface,
                        placement,
                        title.as_deref(),
                        true,
                    ) {
                        self.recover_dock_window(event_loop, surface, error);
                    }
                }
                DockEffect::CloseSurface { surface } => {
                    let Some(dock) = &mut self.session.dock else {
                        break;
                    };
                    dock.native.previews.remove(&surface);
                    let binding = dock
                        .native
                        .window(surface)
                        .and_then(|id| Some((id, dock.native.binding(id)?)));
                    if let Some((id, binding)) = binding
                        && self
                            .session
                            .windows
                            .get(&id)
                            .is_some_and(|window| !window.retiring)
                    {
                        let stale: Vec<_> = self
                            .session
                            .deferred_pane_close
                            .extract_if(|_, pending| {
                                pending.upstream.scope == dockspace::CloseScope::Surface(surface)
                            })
                            .collect();
                        for (_, pending) in stale {
                            dock.resolve_close_plan(
                                pending.upstream.request_id,
                                super::super::CloseDecision::Cancel,
                            );
                        }
                        self.retire_transfer_input(event_loop, id, binding.pane.0);
                        self.session.retire(event_loop, id);
                        self.sync_popups(event_loop, id);
                        self.publish_document_context();
                    }
                }
                DockEffect::CreateProvisionalSurface {
                    surface,
                    bounds,
                    title,
                } => {
                    let attributes = WindowAttributes::default()
                        .with_title(title.unwrap_or_else(|| "Dock preview".into()))
                        .with_visible(false)
                        .with_active(false)
                        .with_resizable(false)
                        .with_window_level(WindowLevel::AlwaysOnTop);
                    if let Ok(window) =
                        event_loop.create_window(apply_bounds(attributes, bounds, true))
                        && window.set_cursor_hittest(false).is_ok()
                        && let Some(dock) = &mut self.session.dock
                    {
                        move_preview(window.as_ref(), bounds);
                        window.set_visible(true);
                        dock.native.previews.insert(surface, window);
                    }
                }
                DockEffect::MoveSurface { surface, bounds } => {
                    let Some(dock) = &self.session.dock else {
                        break;
                    };
                    if let Some(window) = dock.native.previews.get(&surface) {
                        move_preview(window.as_ref(), bounds);
                    } else if let Some(id) = dock.native.window(surface)
                        && let Some(window) = live_window(&mut self.session.windows, id)
                    {
                        if window.window.outer_position().is_ok() {
                            restore_bounds(window.window.as_ref(), bounds);
                        } else {
                            let _ = window.window.request_surface_size(
                                winit::dpi::LogicalSize::new(bounds.width(), bounds.height())
                                    .into(),
                            );
                        }
                    }
                }
                DockEffect::UpdateSurfacePlacement { surface, placement } => {
                    let id = self
                        .session
                        .dock
                        .as_ref()
                        .and_then(|dock| dock.native.window(surface));
                    if let Some(id) = id {
                        let work_areas = self
                            .session
                            .windows
                            .get(&HostWindowId::PRIMARY)
                            .map(|primary| monitors(&self.session, primary.window.as_ref()))
                            .unwrap_or_default();
                        if let Some(window) = live_window(&mut self.session.windows, id) {
                            let target_scale = window.window.scale_factor();
                            let positioned =
                                window.window.outer_position().is_ok() && !work_areas.is_empty();
                            let Some(frame) = resolve_placement(
                                placement,
                                if positioned { &work_areas } else { &[] },
                                target_scale,
                            ) else {
                                continue;
                            };
                            let maximized = frame.state == ViewportWindowState::Maximized;
                            if !maximized && window.window.is_maximized() {
                                window.window.set_maximized(false);
                            }
                            let bounds = frame.bounds;
                            if positioned {
                                restore_bounds(window.window.as_ref(), bounds);
                            } else {
                                let _ = window.window.request_surface_size(
                                    winit::dpi::LogicalSize::new(bounds.width(), bounds.height())
                                        .into(),
                                );
                            }
                            if maximized {
                                window.window.set_maximized(true);
                            }
                        }
                    }
                }
                DockEffect::UpdateSurfaceTitle { surface, title } => {
                    let Some((id, binding)) = self.session.dock.as_ref().and_then(|dock| {
                        let id = dock.native.window(surface)?;
                        Some((id, dock.native.binding(id)?))
                    }) else {
                        continue;
                    };
                    let title = title.unwrap_or_else(|| {
                        self.app
                            .pane_title(binding.pane.0)
                            .unwrap_or(&self.session.config.title)
                            .to_owned()
                    });
                    if let Err(error) =
                        self.command(event_loop, HostCommand::SetTitle { window: id, title })
                    {
                        self.app.on_error(id, &error.to_string());
                    }
                }
                DockEffect::SetSurfaceVisible { surface, visible } => {
                    if let Some(window) = self
                        .session
                        .dock
                        .as_ref()
                        .and_then(|dock| dock.native.previews.get(&surface))
                    {
                        window.set_visible(visible);
                    }
                }
                DockEffect::SetSurfacePassthrough {
                    surface,
                    passthrough,
                } => {
                    if let Some(window) = self
                        .session
                        .dock
                        .as_ref()
                        .and_then(|dock| dock.native.previews.get(&surface))
                    {
                        let _ = window.set_cursor_hittest(!passthrough);
                    }
                }
                DockEffect::ActivateSurface { surface } => {
                    self.activate_dock_surface(surface);
                }
                DockEffect::FocusItem {
                    surface: DOCK_SURFACE,
                    item,
                } => {
                    if let Some(dock) = &mut self.session.dock {
                        dock.pending_focus = Some(item);
                    }
                }
                DockEffect::FocusItem { surface, item } => {
                    if self.session.dock.as_ref().is_some_and(|dock| {
                        dock.dock
                            .item_location(item)
                            .is_some_and(|location| location.surface == surface)
                    }) {
                        self.activate_dock_surface(surface);
                    }
                }
            }
        }
        if let Some(dock) = &mut self.session.dock {
            dock.native.draining = false;
        }
    }

    fn activate_dock_surface(&mut self, surface: DockSurfaceId) {
        let Some(dock) = &mut self.session.dock else {
            return;
        };
        let Some(id) = dock.native.window(surface) else {
            return;
        };
        if dock.native.route_is_live(id) {
            if let Some(window) = live_window(&mut self.session.windows, id) {
                window.activate();
            }
        } else if let Some(binding) = dock.native.windows.get_mut(&id) {
            binding.activate = true;
        }
    }
}

impl HostSession {
    pub(super) fn record_dock_window_placement(&mut self, id: HostWindowId) {
        let Some(dock) = &mut self.dock else { return };
        let Some(binding) = dock
            .native
            .binding(id)
            .filter(|_| dock.native.route_is_live(id))
        else {
            return;
        };
        let Some(window) = self.windows.get(&id).filter(|window| !window.retiring) else {
            return;
        };
        let window = window.window.as_ref();
        if window.is_minimized() == Some(true) || window.fullscreen().is_some() {
            return;
        }
        if window.is_maximized() {
            if let Some(mut existing) = dock.dock.surface_viewport_placement(binding.surface) {
                existing.state = ViewportWindowState::Maximized;
                let _ = dock
                    .dock
                    .record_viewport_placement(binding.surface, existing);
            }
            return;
        }
        let scale_factor = window.scale_factor();
        let (bounds, coordinate_space) = match outer_bounds(window) {
            Some(bounds) => (bounds, platform_coordinate_space()),
            None => {
                let size = window.surface_size().to_logical::<f64>(scale_factor);
                let Ok(bounds) = PhysicalRect::new(0.0, 0.0, size.width, size.height) else {
                    return;
                };
                (bounds, ViewportCoordinateSpace::Logical)
            }
        };
        if bounds.width() >= 1.0
            && bounds.height() >= 1.0
            && let Ok(placement) = ViewportPlacement::new(
                bounds,
                coordinate_space,
                scale_factor,
                ViewportWindowState::Normal,
            )
        {
            let _ = dock
                .dock
                .record_viewport_placement(binding.surface, placement);
        }
    }

    pub(super) fn dock_desktop_drag(&self) -> Option<DesktopDragInput> {
        let id = HostWindowId::PRIMARY;
        let cursor = desktop_cursor(self, id)?;
        let window = self.windows.get(&id)?;
        let dock = self.dock.as_ref()?;
        let presentation = dock.presented.as_ref()?;
        let outer = outer_bounds(window.window.as_ref())?;
        let client = client_bounds(window.window.as_ref())?;
        let viewport = dock_viewport(
            DOCK_SURFACE,
            (outer, client),
            presentation.mapping,
            presentation.surface.layout().bounds,
            window.window.desktop_scale(),
            window.window.scale_factor(),
            window.has_focus(),
        )?;
        let viewports = dock.native.drag_viewports(viewport, |id, binding| {
            let window = self.windows.get(&id)?;
            let native = window.window.as_ref();
            if window.retiring
                || window.active != Some(binding.pane.0)
                || native.is_minimized() == Some(true)
            {
                return None;
            }
            // A PopOut hosts one pane with no primary top or bottom slots.
            let mapping = window.input_mapping();
            let [width, height] = mapping.logical_size().map(f64::from);
            dock_viewport(
                binding.surface,
                (outer_bounds(native)?, client_bounds(native)?),
                mapping,
                LogicalRect::new(0., 0., width, height).ok()?,
                native.desktop_scale(),
                native.scale_factor(),
                window.has_focus(),
            )
        });
        let hit = native_drop_target(self, id);
        let hovered = hit
            .filter(|(hit, _)| *hit == id && viewport.contains_desktop_point(cursor))
            .and_then(|_| viewport.desktop_to_local(cursor).ok());
        Some(DesktopDragInput {
            cursor,
            hovered_surface: hovered.map(|_| DOCK_SURFACE),
            hovered_local_pos: hovered,
            over_foreign_window: hit.is_none() && client.contains(cursor),
            over_own_chrome: hovered.is_none()
                && (hit.is_some() || (outer.contains(cursor) && !client.contains(cursor))),
            monitors: monitors(self, window.window.as_ref()).to_vec(),
            viewports,
        })
    }
}

impl NativeDock {
    fn drag_viewports(
        &self,
        primary: ViewportSnapshot,
        mut sample: impl FnMut(HostWindowId, DockWindowBinding) -> Option<ViewportSnapshot>,
    ) -> Vec<ViewportSnapshot> {
        let mut viewports = Vec::with_capacity(1 + self.windows.len());
        viewports.push(primary);
        for (&id, &binding) in &self.windows {
            if self.route_is_live(id)
                && let Some(snapshot) = sample(id, binding)
            {
                viewports.push(snapshot);
            }
        }
        viewports
    }
}

// Window DPI, desktop units (points on AppKit), and canvas zoom are independent.
fn dock_viewport(
    surface: DockSurfaceId,
    (outer, client): (PhysicalRect, PhysicalRect),
    mapping: fret_render::SurfaceMapping,
    work: LogicalRect,
    backing_per_unit: f64,
    dpi: f64,
    focused: bool,
) -> Option<ViewportSnapshot> {
    let units = ScaleFactor::new(f64::from(mapping.scale()) / backing_per_unit).ok()?;
    let scale = ScaleFactor::new(dpi).ok()?;
    let content = mapping.physical_content_rect();
    let [width, height] = mapping.logical_size().map(f64::from);
    if content.x == 0. && content.y == 0. {
        return ViewportSnapshot::with_chrome_insets(
            surface,
            outer,
            client,
            LogicalSize::new(width, height).ok()?,
            EdgeInsets::new(
                work.x(),
                work.y(),
                width - work.max().x(),
                height - work.max().y(),
            ),
            units,
            scale,
            focused,
        )
        .ok();
    }
    // A letterboxed canvas has its own origin inside the full client area.
    let element = PhysicalRect::new(
        client.x() + f64::from(content.x) / backing_per_unit + work.x() * units.get(),
        client.y() + f64::from(content.y) / backing_per_unit + work.y() * units.get(),
        work.width() * units.get(),
        work.height() * units.get(),
    )
    .ok()?;
    let mut viewport =
        ViewportSnapshot::from_element_bounds(surface, outer, element, work, units, scale, focused);
    viewport.window_client_bounds = Some(client);
    Some(viewport)
}

#[test]
fn viewport_maps_inset_work_area_in_desktop_units() {
    let client = PhysicalRect::new(-500., 30., 400., 300.).unwrap();
    for x in [0., 40.] {
        let mapping = fret_render::SurfaceMapping::new(
            [800., 600.],
            fret_render::Rect::new(x, 0., 800. - x, 600.),
            2.,
            4.,
            [0.; 4],
        );
        let work = LogicalRect::new(0., 20., f64::from(mapping.logical_size()[0]), 100.).unwrap();
        let viewport =
            dock_viewport(DOCK_SURFACE, (client, client), mapping, work, 2., 2., true).unwrap();
        assert_eq!(viewport.window_client_bounds, Some(client));
        assert_eq!(viewport.logical_bounds, work);
        let local = dockspace::LogicalPoint::new(10., 25.).unwrap();
        let point = viewport.local_to_desktop(local).unwrap();
        assert_eq!(point.x(), -480. + f64::from(x) / 2.);
        assert_eq!(point.y(), 80.);
        assert_eq!(viewport.desktop_to_local(point).unwrap(), local);
        assert!(
            !viewport.contains_desktop_point(dockspace::PhysicalPoint::new(-400., 69.).unwrap())
        );
    }
}

#[test]
fn popout_keeps_a_native_frame_when_primary_owns_its_caption() {
    let primary = crate::HostConfig {
        client_titlebar: true,
        decorations: false,
        ..Default::default()
    };
    let config = popout_config(&primary, None);
    assert!(window_attributes(&config).decorations);
    let frame = |config: &crate::HostConfig| {
        WindowOptions::from(config).titlebar([800, 600].into(), 2., config.resizable)
    };
    assert!(!frame(&config).enabled);
    assert!(frame(&primary).enabled);
    assert_eq!(frame(&config).size, [400., 300.]);
    let custom = popout_config(&primary, Some(&crate::PopoutTitlebar::new(36.)));
    assert!(frame(&custom).enabled);
    assert_eq!(
        window_attributes(&custom).decorations,
        cfg!(target_os = "macos")
    );
    let collapsed = popout_config(&primary, Some(&crate::PopoutTitlebar::new(f32::NAN)));
    assert!(!frame(&collapsed).enabled);
    assert!(window_attributes(&collapsed).decorations);
}

#[test]
fn adjacent_live_popout_contributes_its_own_tear_off_threshold() {
    use crate::session::SurfaceCoordinates;
    use dockspace::{
        DefaultMetrics, DockLayout, DockNode, DockPolicy, Dockspace, DragSource, DragTarget,
        DragUpdate, ItemId, LayoutDirection, LogicalPoint, PhysicalPoint,
    };
    let items = [
        ItemId::const_new::<1>(),
        ItemId::const_new::<2>(),
        ItemId::const_new::<3>(),
    ];
    let mut dock = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs(items)),
        DockPolicy::default(),
    )
    .unwrap();
    dock.config_mut().tear_off_threshold = 20.;
    let source = |item| DragSource::Tab {
        tabs: dock.item_location(item).unwrap().node,
        key: item.into(),
    };
    let pop = source(items[2]);
    let drag = source(items[1]);
    let secondary = dock.pop_out(pop, None, None).unwrap();
    dock.drain_effects();
    let snapshot = |surface, x, dpi| {
        let bounds = PhysicalRect::new(x, 0., 800., 600.).unwrap();
        let mapping = SurfaceCoordinates::new([800, 600], dpi, 1.).mapping();
        let work = LogicalRect::new(0., 0., 800. / dpi, 600. / dpi).unwrap();
        dock_viewport(
            surface,
            (bounds, bounds),
            mapping,
            work,
            1.,
            dpi,
            surface == DOCK_SURFACE,
        )
        .unwrap()
    };
    let mut tree = fret_core::UiTree::new();
    let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
    let ui = crate::session::HostedSurface::new(tree, Default::default(), Default::default(), root);
    let pane = ui.paint_identity(SurfaceId(3));
    let mut native = NativeDock::default();
    let mut binding = DockWindowBinding::staging(secondary, pane);
    native.windows.insert(HostWindowId(3), binding);
    assert!(binding.admit(pane));
    native.windows.insert(HostWindowId(2), binding);
    let viewports = native.drag_viewports(snapshot(DOCK_SURFACE, 0., 1.), |id, binding| {
        assert_eq!(id, HostWindowId(2));
        Some(snapshot(binding.surface, 800., 2.))
    });
    assert_eq!(viewports.len(), 2);
    assert_eq!(viewports[1].surface, secondary);
    assert_eq!(viewports[1].desktop_unit_scale.get(), 2.);
    dock.begin_drag(drag, LogicalPoint::ZERO, None).unwrap();
    let mut step = |x| {
        let desktop = DesktopDragInput {
            cursor: PhysicalPoint::new(x, 200.).unwrap(),
            hovered_surface: None,
            hovered_local_pos: None,
            over_foreign_window: false,
            over_own_chrome: false,
            monitors: vec![],
            viewports: viewports.clone(),
        };
        dock.update_drag(
            &DragUpdate::desktop(desktop, LayoutDirection::Ltr, std::time::Duration::ZERO),
            &DefaultMetrics,
        )
        .unwrap()
        .target
    };
    assert_eq!(step(1639.), None);
    assert!(matches!(
        step(1640.),
        Some(DragTarget::NativeTearOff { .. })
    ));
}
