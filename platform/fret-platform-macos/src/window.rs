//! Main-thread window visibility and drag targeting.
use std::num::NonZeroIsize;

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSEvent, NSWindow};
use raw_window_handle::{RawWindowHandle, WindowHandle};

/// Set the opacity of a window identified by its content view, from transparent
/// (`0.0`) to opaque (`1.0`). Returns `false` if no matching window is accessible.
pub fn set_window_alpha(handle: WindowHandle<'_>, alpha: f64) -> bool {
    let (Some(main), RawWindowHandle::AppKit(handle)) = (MainThreadMarker::new(), handle.as_raw())
    else {
        return false;
    };
    let Some(window) = NSApplication::sharedApplication(main)
        .windows()
        .iter()
        .find(|window| {
            window.contentView().is_some_and(|view| {
                std::ptr::from_ref(&*view).cast::<std::ffi::c_void>()
                    == handle.ns_view.as_ptr().cast_const()
            })
        })
    else {
        return false;
    };
    window.setAlphaValue(alpha);
    true
}

/// Find a candidate view in the frontmost window under the pointer.
/// Candidates are opaque view addresses, compared for identity only. Returns the
/// candidate index and top-left view coordinates in logical points on a hit.
pub fn drop_target_window(candidates: &[NonZeroIsize]) -> Option<(usize, [f64; 2])> {
    let main = MainThreadMarker::new()?;
    let cursor = NSEvent::mouseLocation();
    let number = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(cursor, 0, main);
    let native = NSApplication::sharedApplication(main).windowWithWindowNumber(number)?;
    let mut views = vec![native.contentView()?];
    while let Some(view) = views.pop() {
        let address = std::ptr::from_ref(&*view).addr() as isize;
        if let Some(index) = candidates.iter().position(|id| id.get() == address) {
            let point = view.convertPoint_fromView(native.convertPointFromScreen(cursor), None);
            let y = top_left_y(point.y, view.isFlipped(), view.bounds().size.height);
            return Some((index, [point.x, y]));
        }
        views.extend(view.subviews().iter());
    }
    None
}

fn top_left_y(y: f64, flipped: bool, height: f64) -> f64 {
    if flipped { y } else { height - y }
}

#[test]
fn only_unflipped_views_need_a_vertical_reflection() {
    assert_eq!(top_left_y(12.5, true, 100.), 12.5);
    assert_eq!(top_left_y(12.5, false, 100.), 87.5);
}
