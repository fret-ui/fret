#[cfg(target_os = "linux")]
pub(super) use fret_platform_linux::x11::X11;

#[cfg(target_os = "linux")]
pub(super) fn xid(window: &dyn winit::window::Window) -> Option<u32> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok(),
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        _ => None,
    }
}
