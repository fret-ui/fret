use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use dockspace::{
    DockEffect, MonitorWorkArea, PhysicalPoint, PhysicalRect, ScaleFactor, SurfaceId,
    ViewportCoordinateSpace, ViewportPlacement,
};
use winit::{
    dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize, Position, Size},
    window::{Window, WindowAttributes},
};

use super::super::window::{PlatformWindowSeam, surface_origin};
use super::super::{HostSession, SurfacePaintIdentity};
use crate::HostWindowId;

pub(super) fn header_button(
    group: dockspace::NodeId,
    action: &fret_dockspace::dockspace_chrome::SolvedHeaderAction,
    visual: Option<&super::DockHeaderActionVisual>,
    mapping: fret_render::SurfaceMapping,
) -> (accesskit::NodeId, accesskit::Node) {
    use fret_dockspace::dockspace_chrome::HeaderActionId as Id;
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    (group, action.id).hash(&mut hash);
    // Keep action identity stable across scrolling, mirroring and priority changes.
    let id = accesskit::NodeId((1 << 62) | (6 << 56) | (hash.finish() & ((1 << 54) - 1)));
    let mut button = accesskit::Node::new(accesskit::Role::Button);
    button.add_action(accesskit::Action::Click);
    if let Some(tooltip) = visual.and_then(super::DockHeaderActionVisual::tooltip) {
        button.set_description(tooltip);
    }
    let label = visual
        .map(super::DockHeaderActionVisual::label)
        .unwrap_or_default();
    if !label.trim().is_empty() {
        button.set_label(label);
    } else {
        match action.id {
            Id::Zoom => button.set_label("Zoom pane"),
            Id::PaneMenu => button.set_label("More actions"),
            Id::Pin => button.set_label("Pin pane"),
            Id::CollapseDrawer => button.set_label("Collapse drawer"),
            Id::Float => button.set_label("Float pane"),
            Id::PopOut => button.set_label("Move to window"),
            Id::DockBack => button.set_label("Dock pane"),
            Id::Custom(n) => button.set_label(format!("Pane action {n}")),
        }
    }
    button.set_bounds(super::dock_rect(action.bounds, mapping));
    (id, button)
}

pub(in crate::session) const WORK_AREA_REFRESH: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(in crate::session) struct MonitorWorkAreas(Mutex<Option<WorkAreaSnapshot>>);

struct WorkAreaSnapshot {
    monitors: Arc<[MonitorWorkArea]>,
    expires: Instant,
}

impl MonitorWorkAreas {
    fn snapshot(
        &self,
        now: Instant,
        query: impl FnOnce() -> Vec<MonitorWorkArea>,
    ) -> Arc<[MonitorWorkArea]> {
        let mut cache = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(snapshot) = cache.as_ref().filter(|snapshot| now < snapshot.expires) {
            return Arc::clone(&snapshot.monitors);
        }
        let monitors = Arc::from(query());
        *cache = Some(WorkAreaSnapshot {
            monitors: Arc::clone(&monitors),
            expires: now + WORK_AREA_REFRESH,
        });
        monitors
    }

    pub(in crate::session) fn invalidate(&mut self) {
        *self.0.get_mut().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// A native window presents exactly one retained pane. Pending bindings cannot receive input.
#[derive(Debug, Clone, Copy)]
pub(in crate::session) struct DockWindowBinding {
    pub surface: SurfaceId,
    pub pane: SurfacePaintIdentity,
    pub activate: bool,
    live: bool,
}

impl DockWindowBinding {
    pub fn staging(surface: SurfaceId, pane: SurfacePaintIdentity) -> Self {
        Self {
            surface,
            pane,
            activate: false,
            live: false,
        }
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub fn admit(&mut self, presented: SurfacePaintIdentity) -> bool {
        if self.pane != presented || self.live {
            return false;
        }
        self.live = true;
        true
    }
}

#[derive(Default)]
pub(in crate::session) struct NativeDock {
    pub windows: HashMap<HostWindowId, DockWindowBinding>,
    pub previews: HashMap<SurfaceId, Box<dyn Window>>,
    pub moved_device: Option<fret_core::input::InputDeviceId>,
    pub effects: VecDeque<DockEffect>,
    pub draining: bool,
}

impl NativeDock {
    pub fn binding(&self, window: HostWindowId) -> Option<DockWindowBinding> {
        self.windows.get(&window).copied()
    }

    pub fn route_is_live(&self, window: HostWindowId) -> bool {
        self.windows.get(&window).is_none_or(|binding| binding.live)
    }

    pub fn window(&self, surface: SurfaceId) -> Option<HostWindowId> {
        self.windows
            .iter()
            .find_map(|(&window, binding)| (binding.surface == surface).then_some(window))
    }
}

pub fn outer_bounds(window: &dyn Window) -> Option<PhysicalRect> {
    let position = window.outer_position().ok()?;
    let size = window.outer_size();
    let scale = window.desktop_scale();
    PhysicalRect::new(
        f64::from(position.x) / scale,
        f64::from(position.y) / scale,
        f64::from(size.width) / scale,
        f64::from(size.height) / scale,
    )
    .ok()
}

pub fn client_bounds(window: &dyn Window) -> Option<PhysicalRect> {
    let position = surface_origin(window)?;
    let size = window.surface_size();
    let scale = window.desktop_scale();
    PhysicalRect::new(
        f64::from(position.x) / scale,
        f64::from(position.y) / scale,
        f64::from(size.width) / scale,
        f64::from(size.height) / scale,
    )
    .ok()
}

#[cfg(target_os = "macos")]
fn appkit_rect(rect: objc2_foundation::NSRect, desktop_height: f64) -> Option<PhysicalRect> {
    PhysicalRect::new(
        rect.origin.x,
        desktop_height - rect.origin.y - rect.size.height,
        rect.size.width,
        rect.size.height,
    )
    .ok()
}

pub fn monitors(host: &HostSession, window: &dyn Window) -> Arc<[MonitorWorkArea]> {
    if window.outer_position().is_err() {
        return Arc::from([]);
    }
    host.monitor_work_areas
        .snapshot(Instant::now(), || query_monitors(host, window))
}

fn query_monitors(_host: &HostSession, _window: &dyn Window) -> Vec<MonitorWorkArea> {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::NSScreen;
        use objc2_foundation::MainThreadMarker;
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
            .filter_map(|(index, screen)| {
                let bounds = appkit_rect(screen.frame(), height)?;
                Some(MonitorWorkArea::logical_desktop(
                    monitor_area(bounds, appkit_rect(screen.visibleFrame(), height)),
                    bounds,
                    ScaleFactor::new(screen.backingScaleFactor()).ok()?,
                    index == 0,
                ))
            })
            .collect()
    }
    #[cfg(not(target_os = "macos"))]
    {
        #[cfg(target_os = "linux")]
        let x11 = super::super::files::xid(_window).and_then(|_| _host.x11.get());
        #[cfg(target_os = "linux")]
        let desktop_work_area = x11.as_deref().and_then(x11_work_area);
        let primary = _window.primary_monitor();
        _window
            .available_monitors()
            .filter_map(|monitor| {
                let mode_bounds = || {
                    let position = monitor.position()?;
                    let size = monitor.current_video_mode()?.size();
                    PhysicalRect::new(
                        position.x.into(),
                        position.y.into(),
                        size.width.into(),
                        size.height.into(),
                    )
                    .ok()
                };
                #[cfg(target_os = "linux")]
                let bounds = x11
                    .as_deref()
                    .and_then(|(connection, _)| {
                        x11_crtc_bounds(connection, u32::try_from(monitor.native_id()).ok()?)
                    })
                    .or_else(mode_bounds)?;
                #[cfg(not(target_os = "linux"))]
                let bounds = mode_bounds()?;
                #[cfg(target_os = "windows")]
                let work_area = windows_work_area(bounds);
                #[cfg(target_os = "linux")]
                let work_area = desktop_work_area;
                #[cfg(not(any(target_os = "windows", target_os = "linux")))]
                let work_area = None;
                Some(MonitorWorkArea::physical(
                    monitor_area(bounds, work_area),
                    bounds,
                    ScaleFactor::new(monitor.scale_factor()).ok()?,
                    primary.as_ref() == Some(&monitor),
                ))
            })
            .collect()
    }
}

#[cfg(target_os = "linux")]
fn x11_crtc_bounds(
    connection: &x11rb::rust_connection::RustConnection,
    crtc: u32,
) -> Option<PhysicalRect> {
    use std::io::IoSlice;
    use x11rb::connection::RequestConnection;

    // RandR GetCrtcInfo. The CRTC reply gives the rotated desktop extent.
    let extension = connection.extension_information("RANDR").ok()??;
    let mut request = [extension.major_opcode, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    request[2..4].copy_from_slice(&3_u16.to_ne_bytes());
    request[4..8].copy_from_slice(&crtc.to_ne_bytes());
    request[8..12].copy_from_slice(&x11rb::CURRENT_TIME.to_ne_bytes());
    let reply = connection
        .send_request_with_reply::<u32>(&[IoSlice::new(&request)], Vec::new())
        .ok()?
        .raw_reply()
        .ok()?;
    crtc_reply_bounds(&reply)
}

#[cfg(any(target_os = "linux", test))]
pub(in crate::session) fn crtc_reply_bounds(reply: &[u8]) -> Option<PhysicalRect> {
    let [1, 0, .., x0, x1, y0, y1, w0, w1, h0, h1] = *reply.get(..20)? else {
        return None;
    };
    let width = u16::from_ne_bytes([w0, w1]);
    let height = u16::from_ne_bytes([h0, h1]);
    if width == 0 || height == 0 {
        return None;
    }
    PhysicalRect::new(
        i16::from_ne_bytes([x0, x1]).into(),
        i16::from_ne_bytes([y0, y1]).into(),
        width.into(),
        height.into(),
    )
    .ok()
}

fn monitor_area(bounds: PhysicalRect, work_area: Option<PhysicalRect>) -> PhysicalRect {
    let Some(area) = work_area else { return bounds };
    let x = bounds.x().max(area.x());
    let y = bounds.y().max(area.y());
    let width = bounds.max().x().min(area.max().x()) - x;
    let height = bounds.max().y().min(area.max().y()) - y;
    if width > 0.0 && height > 0.0 {
        PhysicalRect::new(x, y, width, height).unwrap_or(bounds)
    } else {
        bounds
    }
}

#[cfg(target_os = "linux")]
fn x11_work_area(
    (connection, screen): &super::super::files::X11Connection,
) -> Option<PhysicalRect> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};

    let root = connection.setup().roots.get(*screen)?.root;
    let current = connection.intern_atom(true, b"_NET_CURRENT_DESKTOP").ok()?;
    let work_area = connection.intern_atom(true, b"_NET_WORKAREA").ok()?;
    let desktop = connection
        .get_property(
            false,
            root,
            current.reply().ok()?.atom,
            AtomEnum::CARDINAL,
            0,
            1,
        )
        .ok()?
        .reply()
        .ok()?
        .value32()?
        .next()?;
    let area = connection
        .get_property(
            false,
            root,
            work_area.reply().ok()?.atom,
            AtomEnum::CARDINAL,
            desktop.checked_mul(4)?,
            4,
        )
        .ok()?
        .reply()
        .ok()?;
    let mut values = area.value32()?;
    PhysicalRect::new(
        f64::from(values.next()? as i32),
        f64::from(values.next()? as i32),
        f64::from(values.next()?),
        f64::from(values.next()?),
    )
    .ok()
}

#[cfg(target_os = "windows")]
fn windows_work_area(bounds: PhysicalRect) -> Option<PhysicalRect> {
    use winsafe::{HMONITOR, RECT, co};

    let rect = RECT {
        left: bounds.x() as i32,
        top: bounds.y() as i32,
        right: bounds.max().x() as i32,
        bottom: bounds.max().y() as i32,
    };
    let work = HMONITOR::MonitorFromRect(rect, co::MONITOR::DEFAULTTONEAREST)
        .GetMonitorInfo()
        .ok()?
        .rcWork;
    PhysicalRect::new(
        work.left.into(),
        work.top.into(),
        f64::from(work.right) - f64::from(work.left),
        f64::from(work.bottom) - f64::from(work.top),
    )
    .ok()
}

pub fn desktop_cursor(host: &HostSession, source: HostWindowId) -> Option<PhysicalPoint> {
    let window = &host.windows.get(&source)?.window;
    if !super::super::window::supports_desktop_hit(window.as_ref()) {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSEvent, NSScreen};
        use objc2_foundation::MainThreadMarker;
        let main = MainThreadMarker::new()?;
        let height = NSScreen::screens(main).firstObject()?.frame().size.height;
        let cursor = NSEvent::mouseLocation();
        PhysicalPoint::new(cursor.x, height - cursor.y).ok()
    }
    #[cfg(target_os = "windows")]
    {
        let cursor = winsafe::GetCursorPos().ok()?;
        PhysicalPoint::new(cursor.x.into(), cursor.y.into()).ok()
    }
    #[cfg(target_os = "linux")]
    {
        let cursor = host
            .x11
            .query_pointer(super::super::files::xid(window.as_ref())?)?;
        cursor
            .same_screen
            .then(|| PhysicalPoint::new(cursor.root_x.into(), cursor.root_y.into()).ok())
            .flatten()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    None
}

pub fn desktop_position(bounds: PhysicalRect) -> Position {
    if cfg!(target_os = "macos") {
        LogicalPosition::new(bounds.x(), bounds.y()).into()
    } else {
        PhysicalPosition::new(bounds.x().round() as i32, bounds.y().round() as i32).into()
    }
}

pub fn desktop_size(bounds: PhysicalRect) -> Size {
    if cfg!(target_os = "macos") {
        LogicalSize::new(bounds.width(), bounds.height()).into()
    } else {
        PhysicalSize::new(
            bounds.width().round() as u32,
            bounds.height().round() as u32,
        )
        .into()
    }
}

pub fn apply_bounds(
    attributes: WindowAttributes,
    bounds: PhysicalRect,
    positioned: bool,
) -> WindowAttributes {
    let size = if positioned {
        desktop_size(bounds)
    } else {
        LogicalSize::new(bounds.width(), bounds.height()).into()
    };
    let attributes = attributes.with_surface_size(size);
    if positioned && !cfg!(target_os = "macos") {
        attributes.with_position(desktop_position(bounds))
    } else {
        attributes
    }
}

/// Applies a saved outer rectangle after the platform knows the window insets.
pub fn restore_bounds(window: &dyn Window, bounds: PhysicalRect) {
    window.set_outer_position(desktop_position(bounds));
    let outer = window.outer_size();
    let inner = window.surface_size();
    let scale = window.desktop_scale();
    let width =
        (bounds.width() - f64::from(outer.width.saturating_sub(inner.width)) / scale).max(1.0);
    let height =
        (bounds.height() - f64::from(outer.height.saturating_sub(inner.height)) / scale).max(1.0);
    if let Ok(client) = PhysicalRect::new(bounds.x(), bounds.y(), width, height) {
        let size = desktop_size(client);
        if window.surface_size() != size.to_physical(window.scale_factor()) {
            let _ = window.request_surface_size(size);
        }
    }
}

pub fn move_preview(window: &dyn Window, bounds: PhysicalRect) {
    window.set_outer_position(desktop_position(bounds));
    let size = desktop_size(bounds);
    if window.surface_size() != size.to_physical(window.scale_factor()) {
        let _ = window.request_surface_size(size);
    }
}

fn scale_rect(rect: PhysicalRect, factor: f64) -> Option<PhysicalRect> {
    if !factor.is_finite() || factor <= 0.0 {
        return None;
    }
    PhysicalRect::new(
        rect.x() * factor,
        rect.y() * factor,
        rect.width() * factor,
        rect.height() * factor,
    )
    .ok()
}

pub fn platform_coordinate_space() -> ViewportCoordinateSpace {
    if cfg!(target_os = "macos") {
        ViewportCoordinateSpace::Logical
    } else {
        ViewportCoordinateSpace::Physical
    }
}

/// Converts a saved `ViewportPlacement` into the current platform's desktop coordinates
/// (logical points on AppKit, physical pixels on Win32/X11).
pub fn placement_desktop_bounds(
    placement: ViewportPlacement,
    target_scale: f64,
) -> Option<PhysicalRect> {
    match (placement.coordinate_space, platform_coordinate_space()) {
        (saved, current) if saved == current => Some(placement.bounds),
        (ViewportCoordinateSpace::Physical, ViewportCoordinateSpace::Logical) => {
            scale_rect(placement.bounds, 1.0 / placement.scale_factor)
        }
        (ViewportCoordinateSpace::Logical, ViewportCoordinateSpace::Physical) => {
            scale_rect(placement.bounds, target_scale)
        }
        _ => Some(placement.bounds),
    }
}

/// Converts a saved `ViewportPlacement` into logical pixels for unpositioned platforms (e.g. Wayland).
pub fn placement_logical_bounds(placement: ViewportPlacement) -> Option<PhysicalRect> {
    match placement.coordinate_space {
        ViewportCoordinateSpace::Logical => Some(placement.bounds),
        ViewportCoordinateSpace::Physical => {
            scale_rect(placement.bounds, 1.0 / placement.scale_factor)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{NodeKind, NodeStyle, UiTree};

    #[test]
    fn only_the_extracted_pane_identity_can_activate_a_staged_window() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let surface = crate::SurfaceId::ROOT;
        let host = HostWindowId(2);
        let painted = (surface, tree.id(), root);
        let mut native = NativeDock::default();
        let binding = native
            .windows
            .entry(host)
            .or_insert_with(|| DockWindowBinding::staging(SurfaceId::const_new::<2>(), painted));
        assert!(!binding.admit((surface, UiTree::new().id(), root)));
        assert!(!native.route_is_live(host));
        let binding = native.windows.get_mut(&host).unwrap();
        assert!(binding.admit(painted));
        assert!(!binding.admit(painted));
        assert!(native.route_is_live(host));
    }

    #[test]
    fn placement_bounds_convert_between_physical_and_logical_spaces() {
        let phys = PhysicalRect::new(300.0, 150.0, 900.0, 600.0).unwrap();
        let saved_phys = ViewportPlacement::physical(phys)
            .with_scale_factor(1.5)
            .unwrap();
        assert_eq!(
            placement_logical_bounds(saved_phys),
            Some(PhysicalRect::new(200.0, 100.0, 600.0, 400.0).unwrap())
        );

        let logical = PhysicalRect::new(200.0, 100.0, 600.0, 400.0).unwrap();
        let saved_logical = ViewportPlacement::logical(logical, 2.0).unwrap();
        assert_eq!(placement_logical_bounds(saved_logical), Some(logical));
        let expected_desktop = if cfg!(target_os = "macos") {
            logical
        } else {
            PhysicalRect::new(400.0, 200.0, 1200.0, 800.0).unwrap()
        };
        assert_eq!(
            placement_desktop_bounds(saved_logical, 2.0),
            Some(expected_desktop)
        );
    }

    #[test]
    fn virtual_desktop_work_area_is_intersected_with_each_monitor() {
        let rect = |x, y, w, h| PhysicalRect::new(x, y, w, h).unwrap();
        let displays = [
            rect(-1600.0, -80.0, 1600.0, 900.0),
            rect(0.0, 0.0, 1920.0, 1080.0),
        ];
        let initial = rect(-1600.0, -80.0, 3520.0, 1120.0);
        let moved_panel = rect(-1552.0, -80.0, 3472.0, 1160.0);
        assert_eq!(
            displays.map(|bounds| monitor_area(bounds, Some(initial))),
            [displays[0], rect(0.0, 0.0, 1920.0, 1040.0)]
        );
        assert_eq!(
            displays.map(|bounds| monitor_area(bounds, Some(moved_panel))),
            [rect(-1552.0, -80.0, 1552.0, 900.0), displays[1]]
        );
        assert_eq!(monitor_area(displays[0], Some(displays[1])), displays[0]);
    }

    #[test]
    fn work_area_cache_refreshes_when_only_the_reserved_area_changes() {
        let mut cache = MonitorWorkAreas::default();
        let now = Instant::now();
        let bounds = PhysicalRect::new(-800.0, 0.0, 800.0, 600.0).unwrap();
        let monitor = |height| {
            let area = PhysicalRect::new(-800.0, 0.0, 800.0, height).unwrap();
            vec![MonitorWorkArea::physical(
                area,
                bounds,
                ScaleFactor::new(1.0).unwrap(),
                false,
            )]
        };
        let first = cache.snapshot(now, || monitor(600.0));
        let recent = cache.snapshot(now, || monitor(560.0));
        assert!(Arc::ptr_eq(&first, &recent));

        let due = now + WORK_AREA_REFRESH;
        let refreshed = cache.snapshot(due, || monitor(560.0));
        assert_eq!(refreshed[0].bounds, first[0].bounds);
        assert_eq!(refreshed[0].work_area.height(), 560.0);
        cache.invalidate();
        assert_eq!(
            cache.snapshot(due, || monitor(580.0))[0].work_area.height(),
            580.0
        );
    }
}
