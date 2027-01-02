//! Window operations on the owning UI thread.
use std::num::NonZeroIsize;
use winsafe::HWND;

/// Whether this HWND has keyboard focus on the calling thread.
pub fn focused(handle: NonZeroIsize) -> bool {
    HWND::GetFocus().is_some_and(|focused| focused.ptr() as isize == handle.get())
}

/// Physical desktop position of the window's client origin.
pub fn client_origin(handle: NonZeroIsize) -> Option<[i32; 2]> {
    let point = win32_window(handle)?
        .ClientToScreen(winsafe::POINT::default())
        .ok()?;
    Some([point.x, point.y])
}

/// Request foreground activation for a window owned by this thread.
pub fn focus(handle: NonZeroIsize) {
    if let Some(hwnd) = win32_window(handle) {
        let _ = hwnd.SetForegroundWindow();
    }
}

/// Hit-test candidate HWNDs and return client coordinates for the topmost match.
pub fn drop_target<T>(
    mut candidates: impl Iterator<Item = (NonZeroIsize, T)>,
) -> Option<(T, [i32; 2])> {
    let cursor = winsafe::GetCursorPos().ok()?;
    let native = HWND::WindowFromPoint(cursor)?;
    // Embedded child HWNDs (IME/accessibility/control subwindows) sit inside a top-level
    // winit HWND. Walk up to the GA_ROOT ancestor before matching candidates and converting
    // cursor coordinates into that window's client space.
    let top = native
        .GetAncestor(winsafe::co::GA::ROOT)
        .unwrap_or(native);
    let top_raw = top.ptr() as isize;
    let (_, target) = candidates.find(|(handle, _)| handle.get() == top_raw)?;
    let point = top.ScreenToClient(cursor).ok()?;
    Some((target, [point.x, point.y]))
}

/// Temporarily hide a popup without suspending painting or focus delivery.
pub fn set_popup_transition_visibility(window: NonZeroIsize, visible: bool) {
    use winsafe::{
        COLORREF,
        co::{LWA, WS_EX},
    };

    let Some(window) = win32_window(window) else {
        return;
    };
    let style = window.style_ex();
    if visible {
        let _ = window.SetLayeredWindowAttributes(COLORREF::default(), 255, LWA::ALPHA);
        window.set_style_ex(style & !WS_EX::LAYERED);
    } else {
        window.set_style_ex(style | WS_EX::LAYERED);
        if window
            .SetLayeredWindowAttributes(COLORREF::default(), 0, LWA::ALPHA)
            .is_err()
        {
            window.set_style_ex(style);
        }
    }
}

fn win32_window(window: NonZeroIsize) -> Option<winsafe::HWND> {
    use winsafe::{EnumThreadWindows, GetCurrentThreadId};

    let handle = window.get();
    let mut found = None;
    let _ = EnumThreadWindows(GetCurrentThreadId(), |hwnd| {
        if hwnd.ptr() as isize != handle {
            return true;
        }
        found = Some(hwnd);
        false
    });
    found
}
