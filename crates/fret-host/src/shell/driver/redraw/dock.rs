//! Dock presentation, focus handoff, overlay hit testing and accessibility.

use super::*;

impl<A: HostApp> Driver<A> {
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn redraw_dock(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        render: impl FnOnce(
            &mut crate::session::HostSession,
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
                if let Some((ui, _)) = host.surfaces.get_mut(&solved.surface_id(dock, pane.item()))
                {
                    ui.inspector.abandon_frame();
                }
            }
        }
        let (stats, composed) = match result {
            Ok(Some((stats, composed))) => (stats.into_stats(&mut self.session), composed),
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

    pub(in crate::session::driver) fn rehit_stationary_primary_mouse(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
    ) {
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
                .map(|pane| dock.surface(pane.item()))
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

    pub(in crate::session::driver) fn settle_overlay_modal_focus(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
    ) {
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
                        .map(|pane| dock.surface(pane.item()))
                        .find(|&surface| surface != overlay && available(surface))
                })
        });
        if let Some(target) = target {
            self.focus_dock_surface(event_loop, target);
        }
    }

    pub(in crate::session::driver) fn change_dock_focus(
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
        let previous = host.show_surface(id, target, &mut self.app);
        let window = host.windows.get_mut(&id).expect("dock window");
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

    pub(super) fn publish_dock_accessibility(&mut self, now: Instant) {
        let host = &mut self.session;
        let Some(dock) = &mut host.dock else {
            return;
        };
        dock.a11y.next_scroll_update = None;
        dock.a11y.pending_projection = false;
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
            .filter(|pane| dock.is_primary_item(pane.item()))
            .map(|&pane| (dock.surface(pane.item()), pane))
            .collect();
        dock.a11y.publish_to_adapter(
            (
                &panes,
                Some(crate::session::docking::DockA11yChrome {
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
            |produce| window.accesskit.update_if_active(produce),
        );
    }
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_dock_focus_target(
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

pub(super) fn update_overlay_modal_return_surface(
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
