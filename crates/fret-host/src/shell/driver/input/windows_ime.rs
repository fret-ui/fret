use fret_platform_windows::{Win32ImeEvent, defer_ime_locks};
use winit::{event::Ime, event_loop::ActiveEventLoop};

use super::{Driver, InputStamp};
use crate::HostWindowId;
use crate::session::{HostApp, HostSession, window::live_window};

impl HostSession {
    pub(in crate::session::driver) fn windows_ime_input_denied(&self, id: HostWindowId) -> bool {
        #[cfg(feature = "external-driver")]
        if self.driver_denies_input(id) {
            return true;
        }
        id == HostWindowId::PRIMARY
            && self
                .dock
                .as_ref()
                .is_some_and(|dock| dock.input.focused_splitter().is_some())
    }
}

impl<A: HostApp> Driver<A> {
    pub(in crate::session::driver) fn drain_all_windows_ime(
        &mut self,
        events: &dyn ActiveEventLoop,
    ) {
        let mut ids = std::mem::take(&mut self.window_ids);
        ids.extend(self.session.windows.iter().filter_map(|(&id, window)| {
            (!window.retiring && window.has_windows_ime()).then_some(id)
        }));
        for id in ids.drain(..) {
            self.drain_windows_ime(events, id);
        }
        self.window_ids = ids;
    }

    pub(super) fn drain_windows_ime(&mut self, events: &dyn ActiveEventLoop, id: HostWindowId) {
        let mut flush = true;
        loop {
            let next = {
                let _busy = defer_ime_locks();
                let Some(window) = self.prepare_windows_ime_drain(id) else {
                    return;
                };
                let tsf = window.uses_tsf_ime();
                window.pop_windows_ime().map(|event| (tsf, event))
            };
            let Some((tsf, event)) = next else {
                if std::mem::take(&mut flush)
                    && let Some(window) = live_window(&mut self.session.windows, id)
                {
                    // A lock grant may enqueue additional events. Grant it only
                    // after current packets have settled and the host guard has dropped.
                    window.flush_windows_ime_locks();
                    continue;
                }
                return;
            };
            let _busy = defer_ime_locks();
            if tsf {
                self.route_windows_tsf(events, id, event);
            } else if let Win32ImeEvent::Preedit {
                text,
                selection_utf8,
                clauses,
                ..
            } = event
            {
                let runs = crate::session::window::windows_clauses(&text, selection_utf8, clauses);
                self.route_ime_with_clauses(events, id, Ime::Preedit(text, selection_utf8), &runs);
            } else if let Some(ime) = imm_event(event) {
                self.route_ime(events, id, ime);
            }
        }
    }

    fn prepare_windows_ime_drain(
        &mut self,
        id: HostWindowId,
    ) -> Option<&mut crate::session::window::NativeWindow> {
        if !self
            .session
            .windows
            .get(&id)
            .is_some_and(|window| window.has_windows_ime() && !window.retiring)
        {
            return None;
        }
        let blocked =
            self.session.windows_ime_input_denied(id) || self.session.modal_blocks_target(id, None);
        let host = &mut self.session;
        let window = live_window(&mut host.windows, id)?;
        let ui = window.active_surface(&mut host.surfaces).map(|(_, ui)| ui);
        if blocked || ui.as_deref().is_some_and(|ui| !window.imm32_current(ui)) {
            if let Some(ui) = ui {
                window.reject_native_edit(ui);
            } else {
                window.invalidate_ime_session();
            }
            return None;
        }
        window.validate_ime_session(ui);
        Some(window)
    }

    fn route_windows_tsf(
        &mut self,
        events: &dyn ActiveEventLoop,
        id: HostWindowId,
        event: Win32ImeEvent,
    ) {
        let Some((window, surface, ui, _)) = self.session.active_mut(id) else {
            return;
        };
        let Some((event, stamp, edit)) = window.windows_ime_event(surface, ui, event) else {
            return;
        };
        self.dispatch_to(
            events,
            id,
            None,
            event.into(),
            InputStamp::WindowsIme(stamp, &edit),
        );
    }
}

fn imm_event(event: Win32ImeEvent) -> Option<Ime> {
    Some(match event {
        Win32ImeEvent::Enabled => Ime::Enabled,
        Win32ImeEvent::Commit(text) => Ime::Commit(text),
        Win32ImeEvent::Cancel => Ime::Disabled,
        _ => return None,
    })
}
