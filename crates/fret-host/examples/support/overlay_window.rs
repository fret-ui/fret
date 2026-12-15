use super::native_gamepad::NativeGamepadSource;
use fret_driver::native::{NativeInputFocusState, VisibilityScheduler};
use winit::{event::Modifiers, window::Window};

#[derive(Default)]
pub(super) struct OverlayWindowAdapter<P> {
    pub input: NativeInputFocusState<Modifiers, P>,
    pub visibility: VisibilityScheduler,
    pub gamepads: NativeGamepadSource,
}
impl<P: Default> OverlayWindowAdapter<P> {
    pub fn new() -> Self {
        Self {
            gamepads: NativeGamepadSource::new(),
            ..Self::default()
        }
    }
    pub fn focus(&mut self, focused: bool) {
        self.input.focus(focused);
        self.gamepads.focus(focused);
    }
    pub fn drawable(&self, window: &dyn Window) -> bool {
        let size = window.surface_size();
        self.visibility.drawable(
            [size.width, size.height],
            window.is_minimized() == Some(true),
        )
    }
}
