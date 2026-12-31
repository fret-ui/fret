//! Desktop geometry in physical pixels.

/// Current cursor coordinates relative to the virtual desktop origin.
pub fn cursor_position() -> Option<[i32; 2]> {
    let p = winsafe::GetCursorPos().ok()?;
    Some([p.x, p.y])
}

/// Work area `[x, y, width, height]` of the monitor nearest the supplied edges.
pub fn monitor_work_area([left, top, right, bottom]: [i32; 4]) -> Option<[f64; 4]> {
    use winsafe::{HMONITOR, RECT, co};
    let rect = RECT {
        left,
        top,
        right,
        bottom,
    };
    let work = HMONITOR::MonitorFromRect(rect, co::MONITOR::DEFAULTTONEAREST)
        .GetMonitorInfo()
        .ok()?
        .rcWork;
    Some([
        work.left.into(),
        work.top.into(),
        f64::from(work.right) - f64::from(work.left),
        f64::from(work.bottom) - f64::from(work.top),
    ])
}
