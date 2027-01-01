//! Main-thread window visibility and drag targeting.
use std::num::NonZeroIsize;

use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSApplication, NSEvent, NSView, NSWindow};
use raw_window_handle::{AppKitWindowHandle, RawWindowHandle, WindowHandle};

fn find_window(handle: WindowHandle<'_>) -> Option<Retained<NSWindow>> {
    let (Some(main), RawWindowHandle::AppKit(handle)) = (MainThreadMarker::new(), handle.as_raw())
    else {
        return None;
    };
    find_view(main, handle)?.window()
}

// Raw handles can be constructed from arbitrary addresses in safe Rust. Only
// compare against live views retained by AppKit, never dereference the handle.
pub(crate) fn find_view(
    main: MainThreadMarker,
    handle: AppKitWindowHandle,
) -> Option<Retained<NSView>> {
    let target = handle.ns_view.as_ptr().cast_const();
    for window in NSApplication::sharedApplication(main).windows().iter() {
        let Some(root) = window.contentView() else {
            continue;
        };
        let mut views = vec![root];
        while let Some(view) = views.pop() {
            if std::ptr::from_ref(&*view).cast::<std::ffi::c_void>() == target {
                return Some(view);
            }
            views.extend(view.subviews().iter());
        }
    }
    None
}

/// Set the opacity of a window identified by its content view, from transparent
/// (`0.0`) to opaque (`1.0`). Returns `false` if no matching window is accessible.
pub fn set_window_alpha(handle: WindowHandle<'_>, alpha: f64) -> bool {
    let Some(window) = find_window(handle) else {
        return false;
    };
    window.setAlphaValue(alpha);
    true
}

/// Returns the hardware maximum refresh rate in hertz for the screen currently
/// hosting `handle` (macOS 12.0+), or `None` off the main thread or when the
/// window has no associated screen.
///
/// Reflects display capability (for example `120` on ProMotion panels), not
/// instantaneous adaptive refresh cadence.
pub fn screen_max_fps_for_window(handle: WindowHandle<'_>) -> Option<u32> {
    let window = find_window(handle)?;
    let screen = window.screen()?;
    crate::screen::screen_max_fps(&screen)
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
            let bounds = view.bounds();
            let coords = top_left_point(
                [point.x, point.y],
                view.isFlipped(),
                [bounds.origin.x, bounds.origin.y],
                bounds.size.height,
            );
            return Some((index, coords));
        }
        views.extend(view.subviews().iter());
    }
    None
}

fn top_left_point(point: [f64; 2], flipped: bool, origin: [f64; 2], height: f64) -> [f64; 2] {
    let x = point[0] - origin[0];
    let y = if flipped {
        point[1] - origin[1]
    } else {
        origin[1] + height - point[1]
    };
    [x, y]
}

#[test]
fn only_unflipped_views_need_a_vertical_reflection() {
    assert_eq!(
        top_left_point([20.0, 12.5], true, [0.0, 0.0], 100.),
        [20.0, 12.5]
    );
    assert_eq!(
        top_left_point([20.0, 12.5], false, [0.0, 0.0], 100.),
        [20.0, 87.5]
    );
    assert_eq!(
        top_left_point([15.0, 25.0], true, [10.0, 20.0], 100.),
        [5.0, 5.0]
    );
    assert_eq!(
        top_left_point([15.0, 25.0], false, [10.0, 20.0], 100.),
        [5.0, 95.0]
    );
}
