//! Desktop geometry in logical points measured from the primary screen's top left.
use crate::LogicalRect;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSEvent, NSScreen};
use objc2_foundation::NSRect;

/// The full and usable areas of one screen in the shared logical desktop.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct MacOsScreenArea {
    /// Full screen bounds, including menu bar and Dock.
    pub frame: LogicalRect,
    /// Region available to application windows.
    pub visible_frame: LogicalRect,
    /// Backing pixels per logical point on this screen.
    pub scale_factor: f64,
    /// Whether this screen defines the desktop origin.
    pub primary: bool,
}

fn desktop_rect(rect: NSRect, primary_height: f64) -> LogicalRect {
    LogicalRect {
        x: rect.origin.x,
        y: primary_height - rect.origin.y - rect.size.height,
        width: rect.size.width,
        height: rect.size.height,
    }
}

/// Return screens in AppKit order, primary first, or an empty list off the main thread.
/// Both frames stay in points even when the screens have different backing scales.
pub fn monitor_work_areas() -> Vec<MacOsScreenArea> {
    let Some(main) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let screens = NSScreen::screens(main);
    let Some(primary) = screens.firstObject() else {
        return Vec::new();
    };
    let height = primary.frame().size.height;
    screens
        .iter()
        .enumerate()
        .map(|(index, screen)| MacOsScreenArea {
            frame: desktop_rect(screen.frame(), height),
            visible_frame: desktop_rect(screen.visibleFrame(), height),
            scale_factor: screen.backingScaleFactor(),
            primary: index == 0,
        })
        .collect()
}

/// Current cursor position in the same logical desktop as [`monitor_work_areas`].
/// Returns `None` off the main thread or when there is no primary screen.
pub fn cursor_logical_position() -> Option<[f64; 2]> {
    let main = MainThreadMarker::new()?;
    let height = NSScreen::screens(main).firstObject()?.frame().size.height;
    let cursor = NSEvent::mouseLocation();
    Some([cursor.x, height - cursor.y])
}

#[test]
fn visible_frame_above_primary_keeps_negative_logical_coordinates() {
    use objc2_foundation::{NSPoint, NSSize};
    let rect = NSRect::new(NSPoint::new(-120.5, 900.), NSSize::new(1440., 876.));
    assert_eq!(
        desktop_rect(rect, 900.),
        LogicalRect {
            x: -120.5,
            y: -876.,
            width: 1440.,
            height: 876.
        }
    );
}
