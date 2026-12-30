use fret_platform_windows::Win32ImeEvent;
use winit::{event::Ime, event_loop::ActiveEventLoop};

use super::Driver;
use crate::HostWindowId;
use crate::session::{HostApp, window::live_window};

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
        while let Some(event) = self
            .prepare_windows_ime_drain(id)
            .and_then(|window| window.pop_windows_ime())
        {
            match event {
                Win32ImeEvent::Enabled => self.route_ime(events, id, Ime::Enabled),
                Win32ImeEvent::Commit(text) => self.route_ime(events, id, Ime::Commit(text)),
                Win32ImeEvent::Cancel => self.route_ime(events, id, Ime::Commit(String::new())),
                Win32ImeEvent::Preedit {
                    text,
                    selection_utf16,
                    clauses,
                } => {
                    let runs =
                        crate::session::window::windows_clauses(&text, selection_utf16, clauses);
                    self.route_ime_with_clauses(
                        events,
                        id,
                        Ime::Preedit(text, None),
                        selection_utf16,
                        &runs,
                    );
                }
                _ => {}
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
        let blocked = self.session.ime_blocked(id);
        let host = &mut self.session;
        let window = live_window(&mut host.windows, id)?;
        let mut ui = window.active_surface(&mut host.surfaces).map(|(_, ui)| ui);
        if blocked {
            if let Some(ui) = ui {
                window.reject_native_edit(ui);
            } else {
                window.invalidate_ime_session();
            }
            return None;
        }
        if let Some(ui) = ui.as_deref_mut()
            && !window.imm32_current(ui)
        {
            window.reject_queued_ime(None, ui);
            return None;
        }
        window.validate_ime_session(ui);
        Some(window)
    }
}
