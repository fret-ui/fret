use winit::event_loop::ActiveEventLoop;

mod keyboard_dispatch;

use super::super::Driver;
use crate::session::HostApp;
use fret_core::InputEvent;

impl<A: HostApp> Driver<A> {
    pub(super) fn handle_dock_popup_key(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        event: &InputEvent,
    ) -> bool {
        self.handle_dock_popup_key_impl(event_loop, event)
    }

    pub(super) fn handle_dock_tab_cycle_key(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        event: &InputEvent,
    ) -> bool {
        self.handle_dock_tab_cycle_key_impl(event_loop, event)
    }
}
