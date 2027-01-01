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
    /// Maximum hardware refresh rate reported by AppKit in hertz (macOS 12.0+).
    ///
    /// Reflects display capability (for example `120` on ProMotion panels or `60`
    /// on fixed-rate displays), not instantaneous adaptive refresh cadence.
    pub max_fps: Option<u32>,
}

pub(crate) fn screen_max_fps(screen: &NSScreen) -> Option<u32> {
    if objc2::available!(macos = 12.0) {
        normalize_max_fps(screen.maximumFramesPerSecond())
    } else {
        None
    }
}

fn normalize_max_fps(raw: isize) -> Option<u32> {
    u32::try_from(raw).ok().filter(|&hz| hz > 0)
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
            max_fps: screen_max_fps(&screen),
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

#[test]
fn normalize_max_fps_rejects_non_positive_and_overflow_values() {
    assert_eq!(normalize_max_fps(-1), None);
    assert_eq!(normalize_max_fps(0), None);
    assert_eq!(normalize_max_fps(60), Some(60));
    assert_eq!(normalize_max_fps(120), Some(120));
    assert_eq!(normalize_max_fps(240), Some(240));
    assert_eq!(normalize_max_fps(isize::MAX), None);
}
