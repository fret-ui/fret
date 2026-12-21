//! Geometry in native logical client pixels, independent of the pane's UI zoom.

use super::{ClientTitlebarConfig, TitlebarPlatform, TitlebarSafeInsets};
use fret_core::Direction;
use fret_render::Rect;
use std::sync::Arc;

/// Current window flags for a synchronous native hit test.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub struct PopoutWindowState {
    /// Exclusive or borderless fullscreen.
    pub fullscreen: bool,
    /// Maximized windows have no active resize edges.
    pub maximized: bool,
    /// Whether the window supports resizing and maximizing.
    pub resizable: bool,
    /// Logical edge width, defaulting to the titlebar policy.
    pub resize_border: Option<f32>,
}

impl From<bool> for PopoutWindowState {
    fn from(resizable: bool) -> Self {
        Self {
            resizable,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone)]
struct PublishedTitlebar {
    bar: PopoutTitlebar,
    pixels: [u32; 2],
    dpi: f64,
}

/// Shared by the native adapter and client router. Invalid geometry routes to the client.
#[derive(Clone, Debug, Default)]
pub struct LivePopoutTitlebar(Arc<std::sync::RwLock<Option<PublishedTitlebar>>>);

impl LivePopoutTitlebar {
    pub(in crate::session) fn publish(
        &self,
        bar: Option<PopoutTitlebar>,
        pixels: [u32; 2],
        dpi: f64,
    ) {
        *self.0.write().expect("titlebar write") =
            bar.map(|bar| PublishedTitlebar { bar, pixels, dpi });
    }

    pub(in crate::session) fn invalidate(&self) {
        self.0.write().expect("titlebar write").take();
    }

    pub(in crate::session) fn current(&self) -> Option<PopoutTitlebar> {
        self.0
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(|v| v.bar.clone())
    }

    /// Convert signed client pixels using the layout published for this exact client.
    pub fn windows_hit_test(
        &self,
        pixels: [u32; 2],
        dpi: f64,
        client: [i32; 2],
        state: PopoutWindowState,
    ) -> isize {
        let snapshot = self.0.read().expect("titlebar read");
        snapshot
            .as_ref()
            .filter(|v| v.pixels == pixels && v.dpi == dpi)
            .map_or(TitlebarHitZone::Client.windows_code(), |v| {
                v.bar.windows_hit_test(pixels, dpi, client, state)
            })
    }
}

/// A platform hook owned by the native window. Uninstalls before releasing the window.
#[must_use]
pub struct PopoutHitTestRegistration(Option<Box<dyn FnOnce()>>);

impl std::fmt::Debug for PopoutHitTestRegistration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PopoutHitTestRegistration")
            .finish_non_exhaustive()
    }
}

impl PopoutHitTestRegistration {
    /// Supply the platform adapter's teardown callback after successful installation.
    pub fn new(uninstall: impl FnOnce() + 'static) -> Self {
        Self(Some(Box::new(uninstall)))
    }
}

impl Drop for PopoutHitTestRegistration {
    fn drop(&mut self) {
        if let Some(uninstall) = self.0.take() {
            uninstall();
        }
    }
}

/// The portion of the client titlebar under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TitlebarHitZone {
    /// Normal application input, including controls and exclusions.
    Client,
    /// Unclaimed caption with native window gestures.
    Caption,
    /// The maximize or restore button.
    MaximizeButton,
}

impl TitlebarHitZone {
    /// Win32 WM_NCHITTEST result, also available to headless platform adapters.
    pub const fn windows_code(self) -> isize {
        match self {
            Self::Client => 1,         // HTCLIENT
            Self::Caption => 2,        // HTCAPTION
            Self::MaximizeButton => 9, // HTMAXBUTTON
        }
    }
}

/// Opt-in policy for a dock pop-out. Its single pane paints the titlebar at
/// the top of its full client area. All rectangles are physical-side logical
/// coordinates, even when the text direction is RTL.
#[derive(Clone, Debug, PartialEq)]
pub struct PopoutTitlebar {
    height: f32,
    direction: Direction,
    policy: ClientTitlebarConfig,
    drag: Option<Rect>,
    exclusions: Arc<[Rect]>,
    maximize: Option<Rect>,
}

impl Default for PopoutTitlebar {
    fn default() -> Self {
        Self {
            height: 32.,
            direction: Direction::Ltr,
            policy: ClientTitlebarConfig::default(),
            drag: None,
            exclusions: Arc::default(),
            maximize: None,
        }
    }
}

fn extent(value: f32) -> f32 {
    if value.is_finite() { value.max(0.) } else { 0. }
}

fn contains(rect: Rect, [x, y]: [f32; 2]) -> bool {
    let right = rect.x + rect.width;
    let bottom = rect.y + rect.height;
    [rect.x, rect.y, right, bottom]
        .into_iter()
        .all(f32::is_finite)
        && (rect.x..right).contains(&x)
        && (rect.y..bottom).contains(&y)
}

impl PopoutTitlebar {
    /// An invalid or zero height retains the native frame.
    #[must_use]
    pub fn new(height: f32) -> Self {
        Self {
            height: extent(height),
            ..Self::default()
        }
    }

    /// Set the logical inline axis for reporting safe insets.
    #[must_use]
    pub fn with_direction(mut self, direction: Direction) -> Self {
        self.direction = direction;
        self
    }

    /// Reuse primary window gesture, resize and reservation settings.
    #[must_use]
    pub fn with_policy(mut self, policy: ClientTitlebarConfig) -> Self {
        self.policy = policy;
        self
    }

    /// Restrict caption gestures to a subregion of the bar.
    #[must_use]
    pub fn with_drag_region(mut self, rect: Rect) -> Self {
        self.drag = Some(rect);
        self
    }

    /// Controls take precedence over both the caption and maximize button.
    #[must_use]
    pub fn with_exclusions(mut self, rects: impl Into<Arc<[Rect]>>) -> Self {
        self.exclusions = rects.into();
        self
    }

    /// Set the native maximize/restore target.
    #[must_use]
    pub fn with_maximize_button(mut self, rect: Rect) -> Self {
        self.maximize = Some(rect);
        self
    }

    /// Requested height before clipping to the window.
    pub fn height(&self) -> f32 {
        self.height
    }

    /// Gesture and platform reservation settings.
    pub fn policy(&self) -> ClientTitlebarConfig {
        self.policy
    }

    /// Resolve safe padding in logical pixels. Native controls stay on their
    /// physical side. Round their reserved width out to whole device pixels.
    pub fn safe_insets(
        &self,
        platform: TitlebarPlatform,
        size: [f32; 2],
        dpi: f64,
    ) -> TitlebarSafeInsets {
        if !dpi.is_finite() || dpi <= 0. {
            return TitlebarSafeInsets::default();
        }
        let width = extent(size[0]);
        let height = self.height.min(extent(size[1]));
        if width == 0. || height == 0. {
            return TitlebarSafeInsets::default();
        }
        let mut insets = TitlebarSafeInsets::resolve(platform, self.direction, height, self.policy);
        let fit = |v: f32| ((f64::from(v) * dpi).ceil() / dpi).min(f64::from(width)) as f32;
        insets.leading = fit(insets.leading);
        insets.trailing = fit(insets.trailing);
        insets
    }

    pub(in crate::session) fn excludes(&self, point: [f32; 2]) -> bool {
        self.exclusions.iter().any(|&rect| contains(rect, point))
    }

    /// Classify logical client coordinates. Edges are half-open. Native macOS
    /// controls always win. Client resize handling owns the top resize band.
    pub fn hit_test(
        &self,
        platform: TitlebarPlatform,
        size: [f32; 2],
        dpi: f64,
        point: [f32; 2],
    ) -> TitlebarHitZone {
        self.classify(platform, size, dpi, point, true)
    }

    fn classify(
        &self,
        platform: TitlebarPlatform,
        size: [f32; 2],
        dpi: f64,
        point: [f32; 2],
        reserve_top: bool,
    ) -> TitlebarHitZone {
        use TitlebarHitZone::{Caption, Client, MaximizeButton};
        let Self {
            height: _,
            direction,
            policy,
            drag,
            exclusions: _,
            maximize,
        } = self;
        let safe = self.safe_insets(platform, size, dpi);
        let (left, right) = match direction {
            Direction::Ltr => (safe.leading, safe.trailing),
            Direction::Rtl => (safe.trailing, safe.leading),
        };
        if !(0.0..extent(size[0])).contains(&point[0])
            || !(0.0..safe.height).contains(&point[1])
            || platform == TitlebarPlatform::MacOs && point[0] < left
            || self.excludes(point)
        {
            return Client;
        }
        if maximize.is_some_and(|rect| contains(rect, point)) {
            return MaximizeButton;
        }
        if reserve_top && point[1] < safe.top
            || (!policy.drag_empty_top_chrome() && !policy.double_click_maximize())
        {
            return Client;
        }
        if drag.map_or(point[0] < size[0] - right, |rect| contains(rect, point)) {
            Caption
        } else {
            Client
        }
    }

    pub(super) fn window_zone(
        &self,
        platform: TitlebarPlatform,
        size: [f32; 2],
        dpi: f64,
        point: [f32; 2],
        state: PopoutWindowState,
    ) -> TitlebarHitZone {
        let border = state
            .resize_border
            .unwrap_or(self.policy.resize_border_width());
        if state.fullscreen
            || (state.resizable
                && !state.maximized
                && platform.supports_client_resize()
                && super::frameless_resize_direction(point, size, border).is_some())
        {
            return TitlebarHitZone::Client;
        }
        let zone = self.classify(platform, size, dpi, point, false);
        if zone == TitlebarHitZone::MaximizeButton && !state.resizable {
            return TitlebarHitZone::Client;
        }
        zone
    }

    /// Resolve WM_NCHITTEST after the native procedure converts the signed
    /// screen point to client pixels. Query current geometry on every message.
    pub fn windows_hit_test(
        &self,
        pixels: [u32; 2],
        dpi: f64,
        client: [i32; 2],
        state: impl Into<PopoutWindowState>,
    ) -> isize {
        let logical = |value: f64| (value / dpi) as f32;
        let size = pixels.map(|v| logical(f64::from(v)));
        let point = client.map(|v| logical(f64::from(v)));
        let zone = self.window_zone(TitlebarPlatform::Windows, size, dpi, point, state.into());
        if zone == TitlebarHitZone::Caption && !self.policy.drag_empty_top_chrome() {
            return TitlebarHitZone::Client.windows_code();
        }
        zone.windows_code()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TitlebarHitZone::{Caption, Client, MaximizeButton};

    #[test]
    fn native_adapter_follows_layout_resize_scale_direction_and_teardown() {
        let live = LivePopoutTitlebar::default();
        let native = live.clone();
        let state = PopoutWindowState::from(true);
        let old = PopoutTitlebar::default().with_maximize_button(Rect::new(350., 0., 50., 32.));
        live.publish(Some(old), [400, 200], 1.);
        assert_eq!(native.windows_hit_test([400, 200], 1., [370, 16], state), 9);
        assert_eq!(native.windows_hit_test([500, 200], 1., [370, 16], state), 1);
        assert_eq!(native.windows_hit_test([400, 200], 2., [370, 16], state), 1);
        live.invalidate();
        assert!(native.current().is_none());
        assert_eq!(native.windows_hit_test([400, 200], 1., [370, 16], state), 1);
        let rebuilt = PopoutTitlebar::default()
            .with_direction(Direction::Rtl)
            .with_maximize_button(Rect::new(0., 0., 50., 32.));
        live.publish(Some(rebuilt), [1000, 400], 2.);
        assert_eq!(native.windows_hit_test([1000, 400], 2., [40, 32], state), 9);
        assert_ne!(
            native.windows_hit_test([1000, 400], 2., [740, 32], state),
            9
        );
        let registration = PopoutHitTestRegistration::new(move || live.invalidate());
        drop(registration);
        assert!(native.current().is_none());
    }

    #[test]
    fn resize_edges_precede_snap_only_when_active() {
        let bar = PopoutTitlebar::default().with_maximize_button(Rect::new(350., 0., 50., 32.));
        let mut flags = PopoutWindowState {
            resizable: true,
            resize_border: Some(10.),
            ..Default::default()
        };
        let hit = |x, y, flags| bar.windows_hit_test([400, 200], 1., [x, y], flags);
        assert_eq!(hit(391, 16, flags), 1);
        assert_eq!(hit(370, 8, flags), 1);
        assert_eq!(hit(8, 16, flags), 1);
        flags.maximized = true;
        assert_eq!(hit(391, 16, flags), 9);
        assert_eq!(hit(8, 2, flags), 2);
        flags.fullscreen = true;
        assert_eq!(hit(370, 16, flags), 1);
        assert_eq!(hit(50, 16, flags), 1);
    }

    #[test]
    fn traffic_lights_stay_left_and_clip_to_the_physical_client() {
        for direction in [Direction::Ltr, Direction::Rtl] {
            let config = PopoutTitlebar::new(38.)
                .with_direction(direction)
                .with_policy(
                    ClientTitlebarConfig::default().with_macos_traffic_lights_width(77.25),
                );
            for dpi in [1., 1.25, 1.5, 2., 3.] {
                let reserved = ((77.25_f64 * dpi).ceil() / dpi) as f32;
                for width in [0., 1., 50., 77., 78., 500.] {
                    let safe = config.safe_insets(TitlebarPlatform::MacOs, [width, 28.], dpi);
                    let expected = reserved.min(width);
                    let pair = if direction == Direction::Ltr {
                        (expected, 0.)
                    } else {
                        (0., expected)
                    };
                    assert_eq!((safe.leading(), safe.trailing()), pair);
                    assert!(safe.height() <= 28. && safe.top() == 0.);
                    let hit =
                        |x| config.hit_test(TitlebarPlatform::MacOs, [width, 28.], dpi, [x, 20.]);
                    assert_eq!(hit(expected - 0.01), Client);
                    if width > expected {
                        assert_eq!(hit(expected), Caption);
                    }
                }
            }
        }
    }

    #[test]
    fn exclusions_override_drag_and_snap_and_edges_are_half_open() {
        let bar = PopoutTitlebar::new(32.)
            .with_drag_region(Rect::new(10., 0., 370., 50.))
            .with_maximize_button(Rect::new(340., 0., 40., 32.))
            .with_exclusions([Rect::new(20., 0., 40., 40.), Rect::new(365., 0., 20., 40.)]);
        let hit = |x, y| bar.hit_test(TitlebarPlatform::Windows, [400., 200.], 2., [x, y]);
        assert_eq!(hit(10., 10.), Caption);
        assert_eq!(hit(20., 10.), Client);
        assert_eq!(hit(60., 10.), Caption);
        assert_eq!(hit(60., 32.), Client);
        assert_eq!(hit(340., 0.), MaximizeButton);
        assert_eq!(hit(365., 16.), Client);
        assert_eq!(hit(380., 16.), Client);
        assert_eq!(hit(5., 10.), Client);
        assert_eq!(hit(f32::NAN, 10.), Client);
        assert_eq!(bar.windows_hit_test([800, 400], 2., [680, 32], true), 9);
        assert_eq!(bar.windows_hit_test([800, 400], 2., [680, 32], false), 1);
        assert_eq!(bar.windows_hit_test([800, 400], 2., [679, 32], true), 2);
        assert_eq!(bar.windows_hit_test([800, 400], 2., [-1, 32], true), 1);
        for dpi in [0., -1., f64::INFINITY, f64::NAN] {
            assert_eq!(bar.windows_hit_test([800, 400], dpi, [680, 32], true), 1);
        }
    }

    #[test]
    fn popout_flags_gate_maximize_restore_and_fullscreen_caption_hits() {
        use crate::{HostCommand, HostWindowId, TitlebarState};
        let window = HostWindowId(22);
        let mut state = TitlebarState::from_frame(window, true, true, [500., 100.])
            .with_platform(TitlebarPlatform::Windows);
        let bar = PopoutTitlebar::default().with_maximize_button(Rect::new(410., 0., 40., 32.));
        let point = [430., 15.];
        assert_eq!(state.popout_hit_zone(&bar, 1., point), MaximizeButton);
        assert!(
            matches!(state.maximize_button(), Some(HostCommand::SetMaximized {
            window: target, maximized: true
        }) if target == window)
        );
        state.set_window_state(true, false, true);
        assert!(
            matches!(state.maximize_button(), Some(HostCommand::SetMaximized {
            window: target, maximized: false
        }) if target == window)
        );
        state.set_window_state(false, false, false);
        assert_eq!(state.popout_hit_zone(&bar, 1., point), Client);
        assert!(state.maximize_button().is_none());
        assert_eq!(state.popout_hit_zone(&bar, 1., [40., 20.]), Caption);
        state.set_window_state(false, true, true);
        assert_eq!(state.popout_hit_zone(&bar, 1., [40., 20.]), Client);
        assert!(state.maximize_button().is_none());
        state.set_window_state(false, false, true);
        let mac = state.with_platform(TitlebarPlatform::MacOs);
        assert_eq!(mac.popout_hit_zone(&bar, 2., [40., 20.]), Client);
    }

    #[test]
    fn invalid_rectangles_and_collapsed_bars_do_not_create_drag_targets() {
        let hit = |bar: PopoutTitlebar| {
            bar.hit_test(TitlebarPlatform::Linux, [500., 80.], 1., [50., 12.])
        };
        for value in [-1., 0., f32::NAN, f32::INFINITY] {
            assert_eq!(hit(PopoutTitlebar::new(value)), Client);
            assert_eq!(
                hit(PopoutTitlebar::default().with_drag_region(Rect::new(0., 0., value, 32.))),
                Client
            );
        }
    }
}
