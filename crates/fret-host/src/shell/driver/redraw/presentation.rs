//! Window settlement, input lock delivery and retirement.

use super::*;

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
            let previous = host.show_surface(id, Some(surface), &mut self.app);
            let window = host.windows.get_mut(&id).expect("presenting window");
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

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn finish_window_frame(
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
                if crate::session::driver::input::failed_lock_acquisition(
                    response.pointer_lock,
                    applied,
                ) {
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
            PresentedFrame::Wgpu(stats) => {
                let commands = self.app.presented(surface, id, *stats);
                self.session.spare_frame_stats = Some(stats);
                commands
            }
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

    pub(in crate::session::driver) fn finish_retirement(&mut self, id: HostWindowId) {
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
}
