#![warn(missing_docs)]

use super::*;
use crate::session::{ClientTitlebarConfig, TitlebarPlatform, TitlebarSafeInsets};
use fret_core::Direction;
use fret_dockspace::SurfaceHit;
use fret_render::Rect;

fn dimension(value: f32) -> f32 {
    if value.is_finite() { value.max(0.) } else { 0. }
}

impl Default for ClientTitlebarConfig {
    fn default() -> Self {
        Self {
            drag_empty_top_chrome: true,
            double_click_maximize: true,
            resize_border_width: 6.0,
            double_click_max_interval_ms: 500,
            double_click_max_distance: 4.0,
            caption_buttons_width: 138.0,
            macos_traffic_lights_width: 78.0,
        }
    }
}

impl ClientTitlebarConfig {
    fn normalized(self) -> Self {
        let Self {
            drag_empty_top_chrome,
            double_click_maximize,
            resize_border_width,
            double_click_max_interval_ms,
            double_click_max_distance,
            caption_buttons_width,
            macos_traffic_lights_width,
        } = self;
        Self {
            drag_empty_top_chrome,
            double_click_maximize,
            resize_border_width: dimension(resize_border_width),
            double_click_max_interval_ms,
            double_click_max_distance: dimension(double_click_max_distance),
            caption_buttons_width: dimension(caption_buttons_width),
            macos_traffic_lights_width: dimension(macos_traffic_lights_width),
        }
    }

    /// Allow dragging from unclaimed top chrome (default true).
    pub fn drag_empty_top_chrome(&self) -> bool {
        self.drag_empty_top_chrome
    }

    /// Allow dragging from unclaimed top chrome.
    #[must_use]
    pub fn with_drag_empty_top_chrome(mut self, value: bool) -> Self {
        self.drag_empty_top_chrome = value;
        self
    }

    /// Toggle maximization on a qualifying double-click (default true).
    pub fn double_click_maximize(&self) -> bool {
        self.double_click_maximize
    }

    /// Toggle maximization on a qualifying double-click.
    #[must_use]
    pub fn with_double_click_maximize(mut self, value: bool) -> Self {
        self.double_click_maximize = value;
        self
    }

    /// Width of the inside resize band in logical pixels (default 6.0).
    pub fn resize_border_width(&self) -> f32 {
        self.resize_border_width
    }

    /// Width of the inside resize band in logical pixels.
    #[must_use]
    pub fn with_resize_border_width(mut self, value: f32) -> Self {
        self.resize_border_width = dimension(value);
        self
    }

    /// Maximum time between presses in milliseconds (default 500).
    pub fn double_click_max_interval_ms(&self) -> u32 {
        self.double_click_max_interval_ms
    }

    /// Maximum time between presses in milliseconds.
    #[must_use]
    pub fn with_double_click_max_interval_ms(mut self, value: u32) -> Self {
        self.double_click_max_interval_ms = value;
        self
    }

    /// Maximum Euclidean distance between presses in logical pixels (default 4.0).
    pub fn double_click_max_distance(&self) -> f32 {
        self.double_click_max_distance
    }

    /// Maximum Euclidean distance between presses in logical pixels.
    #[must_use]
    pub fn with_double_click_max_distance(mut self, value: f32) -> Self {
        self.double_click_max_distance = dimension(value);
        self
    }

    /// Width reserved for caption buttons in logical pixels (default 138.0).
    pub fn caption_buttons_width(&self) -> f32 {
        self.caption_buttons_width
    }

    /// Width reserved for caption buttons in logical pixels.
    #[must_use]
    pub fn with_caption_buttons_width(mut self, value: f32) -> Self {
        self.caption_buttons_width = dimension(value);
        self
    }

    /// Width reserved for macOS traffic lights in logical pixels (default 78.0).
    pub fn macos_traffic_lights_width(&self) -> f32 {
        self.macos_traffic_lights_width
    }

    /// Width reserved for macOS traffic lights in logical pixels.
    #[must_use]
    pub fn with_macos_traffic_lights_width(mut self, value: f32) -> Self {
        self.macos_traffic_lights_width = dimension(value);
        self
    }
}

impl TitlebarPlatform {
    pub(in crate::session) fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    /// Whether the client owns edge resizing. AppKit retains the native frame.
    pub fn supports_client_resize(self) -> bool {
        matches!(self, Self::Windows | Self::Linux)
    }
}

impl TitlebarSafeInsets {
    /// Resolve logical padding for physically fixed native controls. RTL swaps
    /// the horizontal reservations. The resize strip never exceeds the bar.
    pub fn resolve(
        platform: TitlebarPlatform,
        direction: Direction,
        top_bar_height: f32,
        config: ClientTitlebarConfig,
    ) -> Self {
        let height = dimension(top_bar_height);
        if height == 0. {
            return Self::default();
        }
        let (left, right) = match platform {
            TitlebarPlatform::MacOs => (config.macos_traffic_lights_width(), 0.),
            TitlebarPlatform::Windows | TitlebarPlatform::Linux => {
                (0., config.caption_buttons_width())
            }
        };
        let (leading, trailing) = match direction {
            Direction::Ltr => (left, right),
            Direction::Rtl => (right, left),
        };
        Self {
            leading,
            trailing,
            top: if platform.supports_client_resize() {
                config.resize_border_width().min(height)
            } else {
                0.
            },
            height,
        }
    }

    /// Padding at the start of the inline axis.
    pub fn leading(&self) -> f32 {
        self.leading
    }
    /// Padding at the end of the inline axis.
    pub fn trailing(&self) -> f32 {
        self.trailing
    }
    /// Padding above interactive content for the resize band.
    pub fn top(&self) -> f32 {
        self.top
    }
    /// Total visible height of the top bar in logical pixels.
    pub fn height(&self) -> f32 {
        self.height
    }
}

/// Fixed-height bars in logical pixels and an optional full-client overlay.
/// Top chrome gets first claim in a short window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowChromeSlots {
    top: Option<(SurfaceId, f32)>,
    bottom: Option<(SurfaceId, f32)>,
    overlay: Option<SurfaceId>,
    client_titlebar: Option<ClientTitlebarConfig>,
}

impl WindowChromeSlots {
    /// Enable window gestures in unclaimed areas of the top slot.
    #[must_use]
    pub fn with_client_titlebar(mut self, config: ClientTitlebarConfig) -> Self {
        self.client_titlebar = Some(config.normalized());
        self
    }

    /// Return the optional gesture and safe-area policy.
    pub fn client_titlebar(&self) -> Option<ClientTitlebarConfig> {
        self.client_titlebar
    }

    /// Reserve the top bar with the given logical height.
    #[must_use]
    pub fn with_top(mut self, surface: SurfaceId, height: f32) -> Self {
        self.top = Some((surface, height));
        self
    }

    /// Reserve the bottom bar with the given logical height.
    #[must_use]
    pub fn with_bottom(mut self, surface: SurfaceId, height: f32) -> Self {
        self.bottom = Some((surface, height));
        self
    }

    /// Paints above all panes and bars. Use a pass-through root for uncovered areas.
    #[must_use]
    /// Use `hit: .none` on a non-modal root so uncovered regions reach the dock.
    /// See [`HostSession::audit_overlay_passthrough`].
    pub fn with_overlay(mut self, surface: SurfaceId) -> Self {
        self.overlay = Some(surface);
        self
    }

    /// The configured full-client overlay surface.
    pub fn overlay(&self) -> Option<SurfaceId> {
        self.overlay
    }

    /// The configured top surface and its requested logical height.
    pub fn top(&self) -> Option<(SurfaceId, f32)> {
        self.top
    }
    /// The configured bottom surface and its requested logical height.
    pub fn bottom(&self) -> Option<(SurfaceId, f32)> {
        self.bottom
    }

    fn boundaries(self, height: f32) -> [f32; 2] {
        let Self {
            top,
            bottom,
            overlay: _,
            client_titlebar: _,
        } = self;
        let height = height.max(0.);
        let top_end = top.map_or(0., |(_, h)| h.max(0.).min(height));
        let bottom_start = (height - bottom.map_or(0., |(_, h)| h.max(0.))).max(top_end);
        [top_end, bottom_start]
    }

    /// The remaining logical work area after both bars are allocated.
    pub fn work_rect(self, [width, height]: [f32; 2]) -> Rect {
        let [top_end, bottom_start] = self.boundaries(height);
        Rect::new(0., top_end, width.max(0.), bottom_start - top_end)
    }
}

// Placement IDs are internal to the host. Chrome never enters the dock document.
#[derive(Clone, Copy, Default)]
pub(super) struct ChromeBindings {
    pub(super) config: WindowChromeSlots,
    generation: u64,
    slots: [Option<(ItemId, SurfaceId)>; 3],
}

impl ChromeBindings {
    pub(super) fn resolve(
        config: WindowChromeSlots,
        dock: &DockContainer,
        surfaces: &Surfaces,
    ) -> Result<Self, HostError> {
        let WindowChromeSlots {
            top,
            bottom,
            overlay,
            client_titlebar,
        } = config;
        let mut bindings = Self {
            config: WindowChromeSlots {
                top,
                bottom,
                overlay,
                client_titlebar: client_titlebar.map(ClientTitlebarConfig::normalized),
            },
            generation: dock.pending_slots.generation.wrapping_add(1),
            slots: [None; 3],
        };
        let bar = |(surface, height)| (surface, Some(height));
        let slots = [top.map(bar), bottom.map(bar), overlay.map(|id| (id, None))];
        for (index, slot) in slots.into_iter().enumerate() {
            let Some((surface, height)) = slot else {
                continue;
            };
            if !surfaces.contains_key(&surface) {
                return Err(HostError::MissingSurface(surface));
            }
            if height.is_some_and(|height| !height.is_finite() || height < 0.)
                || bindings.item(surface).is_some()
                || dock.items.contains_key(&surface)
                || dock.closing.contains(&surface)
            {
                return Err(HostError::Dock);
            }
            let item = if dock.keys.is_some() {
                // Reserve every committed ID until the presentation swaps, including
                // IDs of bars which the candidate omits or moves to the other edge.
                dock.slots
                    .item(surface)
                    .or_else(|| dock.pending_slots.item(surface))
                    .or_else(|| {
                        (1..=u64::MAX).rev().filter_map(ItemId::try_new).find(|id| {
                            !dock.bindings.contains_key(id)
                                && bindings.surface(*id).is_none()
                                && dock.slots.surface(*id).is_none()
                                && dock.pending_slots.surface(*id).is_none()
                        })
                    })
            } else {
                ItemId::try_new(surface.0).filter(|&id| !dock.is_item_open(id))
            }
            .ok_or(HostError::Dock)?;
            bindings.slots[index] = Some((item, surface));
        }
        Ok(bindings)
    }

    pub(super) fn surface(&self, item: ItemId) -> Option<SurfaceId> {
        self.slots
            .iter()
            .flatten()
            .find(|pair| pair.0 == item)
            .map(|pair| pair.1)
    }

    pub(super) fn item(&self, surface: SurfaceId) -> Option<ItemId> {
        self.slots
            .iter()
            .flatten()
            .find(|pair| pair.1 == surface)
            .map(|pair| pair.0)
    }

    pub(super) fn surfaces(&self) -> impl Iterator<Item = SurfaceId> + '_ {
        self.slots.iter().flatten().map(|pair| pair.1)
    }

    pub(super) fn overlay_surface(&self) -> Option<SurfaceId> {
        self.slots[2].map(|(_, surface)| surface)
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn overlay_item(&self) -> Option<ItemId> {
        self.slots[2].map(|(item, _)| item)
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn overlay_placement(&self, [width, height]: [f32; 2]) -> Option<PanePlacement> {
        let item = self.overlay_item()?;
        let clip = Rect::new(0., 0., width, height);
        (width > 0. && height > 0.).then_some(PanePlacement {
            surface: DOCK_SURFACE,
            item,
            layout_bounds: clip,
            clip,
        })
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn layout(
        &self,
        size: [f32; 2],
    ) -> Result<(LogicalRect, [Option<PanePlacement>; 2]), HostError> {
        let [width, height] = size;
        let [top_end, bottom_start] = self.config.boundaries(height);
        let bounds = LogicalRect::new(
            0.,
            top_end.into(),
            width.into(),
            f64::from(bottom_start) - f64::from(top_end),
        )
        .map_err(|_| HostError::Dock)?;
        let rects = [
            Rect::new(0., 0., width, top_end),
            Rect::new(0., bottom_start, width, height - bottom_start),
        ];
        let bars = std::array::from_fn(|index| {
            let (item, _) = self.slots[index]?;
            let clip = rects[index];
            (clip.width > 0. && clip.height > 0.).then_some(PanePlacement {
                surface: DOCK_SURFACE,
                item,
                layout_bounds: clip,
                clip,
            })
        });
        Ok((bounds, bars))
    }
}

impl DockContainer {
    pub(in crate::session) fn titlebar_policy(&self) -> Option<(ClientTitlebarConfig, u64)> {
        Some((self.slots.config.client_titlebar()?, self.slots.generation))
    }

    pub(super) fn dock_item(&self, surface: SurfaceId) -> Result<ItemId, HostError> {
        self.bound_item(surface)
            .filter(|_| !self.reserves_chrome_surface(surface))
            .ok_or(HostError::Dock)
    }

    pub(in crate::session) fn reserves_chrome_surface(&self, surface: SurfaceId) -> bool {
        self.slots.item(surface).is_some() || self.pending_slots.item(surface).is_some()
    }
}

impl HostSession {
    /// Whether the embedding platform installed a native non-client adapter.
    pub fn popout_hit_test_installed(&self, window: HostWindowId) -> bool {
        self.windows
            .get(&window)
            .is_some_and(|w| w.popout_hook.is_some())
    }

    /// Return logical padding for the committed primary top bar or a detached
    /// pane's client titlebar. Before primary presentation use the staged height.
    pub fn window_titlebar_safe_insets(&self, window: HostWindowId) -> TitlebarSafeInsets {
        if let Some(native) = self.windows.get(&window)
            && let Some(bar) = native
                .popout_titlebar
                .as_ref()
                .and_then(|live| live.current())
        {
            return bar.safe_insets(
                TitlebarPlatform::current(),
                native.client_size(),
                native.coordinates.dpi(),
            );
        }
        let Some(dock) = self
            .dock
            .as_ref()
            .filter(|_| window == HostWindowId::PRIMARY)
        else {
            return TitlebarSafeInsets::default();
        };
        let (slots, direction, height) = if let Some(frame) = &dock.presented {
            (
                dock.slots.config,
                frame.surface.layout().direction,
                frame.surface.bars[0].map_or(0., |bar| bar.clip.height),
            )
        } else {
            (
                dock.pending_slots.config,
                dock.metrics.direction,
                dock.pending_slots.config.top().map_or(0., |bar| bar.1),
            )
        };
        let Some(config) = slots.client_titlebar() else {
            return TitlebarSafeInsets::default();
        };
        let platform = TitlebarPlatform::current();
        let direction = match direction {
            LayoutDirection::Ltr => Direction::Ltr,
            LayoutDirection::Rtl => Direction::Rtl,
        };
        TitlebarSafeInsets::resolve(platform, direction, height, config)
    }

    fn resolve_chrome_slots(&self, config: WindowChromeSlots) -> Result<ChromeBindings, HostError> {
        let WindowChromeSlots {
            top,
            bottom,
            overlay,
            client_titlebar: _,
        } = config;
        for id in [top.map(|bar| bar.0), bottom.map(|bar| bar.0), overlay]
            .into_iter()
            .flatten()
        {
            if self
                .window_for_surface(id)
                .is_some_and(|window| window != HostWindowId::PRIMARY)
            {
                return Err(HostError::SurfaceAlreadyPresented(id));
            }
        }
        let dock = self.dock.as_ref().ok_or(HostError::Dock)?;
        ChromeBindings::resolve(config, dock, &self.surfaces)
    }

    pub(in crate::session) fn set_window_chrome_slots_returning_closed(
        &mut self,
        config: WindowChromeSlots,
    ) -> Result<Vec<crate::session::popup_bridge::OverlayMenuState>, HostError> {
        let slots = self.resolve_chrome_slots(config)?;
        self.dock.as_mut().ok_or(HostError::Dock)?.pending_slots = slots;
        let closed = self.close_overlay_menus_not_on(config.overlay());
        if let Some(window) = self.windows.get_mut(&HostWindowId::PRIMARY) {
            window.reset_titlebar();
            window.request_redraw();
        }
        Ok(closed)
    }

    /// Stages registered chrome for the next successful presentation. Input and
    /// accessibility keep their committed placements until that frame is visible.
    pub fn set_window_chrome_slots(&mut self, config: WindowChromeSlots) -> Result<(), HostError> {
        let _ = self.set_window_chrome_slots_returning_closed(config)?;
        Ok(())
    }
}

impl crate::session::HostedSurface {
    /// Checks whether the overlay's non-modal hit shape swallows full-client pointer
    /// hits in logical client coordinates. Active modal layers own their backdrop.
    pub fn overlay_swallows_non_modal_hits(&self, [width, height]: [f32; 2]) -> bool {
        if !(width > 0. && height > 0.) || self.tree.has_interactive_modal(self.root) {
            return false;
        }
        let dx = 0.5_f32.min(width * 0.5);
        let dy = 0.5_f32.min(height * 0.5);
        [
            [dx, dy],
            [width - dx, dy],
            [dx, height - dy],
            [width - dx, height - dy],
            [width * 0.5, height * 0.5],
        ]
        .into_iter()
        .all(|point| self.tree.hit_test_with(self.root, point, None).is_some())
    }
}

impl HostSession {
    /// Identifies a presented full-client overlay whose non-modal root consumes
    /// uncovered hits. Pending slot changes take effect only after presentation.
    pub fn audit_overlay_passthrough(&self) -> Option<SurfaceId> {
        let frame = self.dock.as_ref()?.presented.as_ref()?;
        let id = frame.surface.overlay_surface()?;
        self.surface(id)?
            .overlay_swallows_non_modal_hits(frame.mapping.logical_size())
            .then_some(id)
    }

    #[allow(dead_code)]
    pub(in crate::session) fn report_overlay_hits(&mut self, app: &mut impl HostApp) {
        let blocked = self.audit_overlay_passthrough();
        if let Some(dock) = &mut self.dock
            && std::mem::replace(&mut dock.reported_overlay, blocked) != blocked
            && let Some(id) = blocked
        {
            app.on_error(HostWindowId::PRIMARY, &format!(
                "Non-modal window overlay {id:?} blocks dock pointer input. Set hit: .none on the overlay root."
            ));
        }
    }
}

/// The dock engine owns its work area. The host owns placements outside it.
pub(in crate::session) struct SolvedWindow {
    pub(super) dock: SolvedSurface,
    pub(super) slots: ChromeBindings,
    pub(in crate::session) bars: [Option<PanePlacement>; 2],
    pub(in crate::session) overlay: Option<PanePlacement>,
}

impl std::ops::Deref for SolvedWindow {
    type Target = SolvedSurface;
    fn deref(&self) -> &Self::Target {
        &self.dock
    }
}

impl SolvedWindow {
    pub(in crate::session) fn overlay_surface(&self) -> Option<SurfaceId> {
        self.overlay?;
        self.slots.overlay_surface()
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    #[allow(dead_code)]
    pub(in crate::session) fn surface_id(&self, dock: &DockContainer, item: ItemId) -> SurfaceId {
        self.slots
            .surface(item)
            .unwrap_or_else(|| dock.surface(item))
    }

    pub(in crate::session) fn classify_drag(
        &self,
        point: LogicalPoint,
    ) -> (Option<LogicalPoint>, bool) {
        (
            self.layout().bounds.contains(point).then_some(point),
            self.bar_hit(point).is_some(),
        )
    }

    pub(in crate::session) fn has_work_area(&self) -> bool {
        let bounds = self.layout().bounds;
        bounds.width() > 0. && bounds.height() > 0.
    }

    pub(in crate::session) fn all_panes(&self) -> impl Iterator<Item = &PanePlacement> {
        self.dock
            .panes()
            .iter()
            .filter(|_| self.has_work_area())
            .chain(self.bars.iter().flatten())
            .chain(self.overlay.iter())
    }

    pub(in crate::session) fn placement(&self, item: ItemId) -> Option<PanePlacement> {
        self.overlay
            .iter()
            .chain(self.bars.iter().flatten())
            .find(|pane| pane.item == item)
            .copied()
            .or_else(|| self.dock.placement(item).filter(|_| self.has_work_area()))
    }

    pub(in crate::session) fn bar_hit(
        &self,
        point: LogicalPoint,
    ) -> Option<(PanePlacement, [f32; 2])> {
        if self.layout().bounds.contains(point) {
            return None;
        }
        self.bars.iter().flatten().find_map(|&bar| {
            let clip = bar.clip;
            (point.x() >= 0.
                && point.x() < f64::from(clip.width)
                && point.y() >= f64::from(clip.y)
                && point.y() < f64::from(clip.y + clip.height))
            .then(|| {
                (
                    bar,
                    bar.captured_point([point.x() as f32, point.y() as f32]),
                )
            })
        })
    }

    pub(in crate::session) fn hit_test(&self, point: LogicalPoint) -> Option<SurfaceHit> {
        if self.layout().bounds.contains(point) {
            return self.dock.hit_test(point);
        }
        let (placement, local) = self.bar_hit(point)?;
        if self.popup().is_some() {
            return Some(SurfaceHit::PopupBackdrop);
        }
        Some(SurfaceHit::Pane {
            placement,
            local,
            background_floating: None,
        })
    }

    pub(in crate::session) fn pane_hit(
        &self,
        point: LogicalPoint,
    ) -> Option<(PanePlacement, [f32; 2])> {
        match self.hit_test(point)? {
            SurfaceHit::Pane {
                placement, local, ..
            } => Some((placement, local)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{HostedSurface, SurfaceCoordinates};
    use dockspace::{Axis, DockNode};
    use fret_core::{
        NodeKind, NodeStyle, UiTree,
        behaviors::KeepLifecycle,
        layout::{EdgeInsets, Length},
    };
    use fret_data::{DataStore, SharedReadStore, UiValue};

    const LEFT: SurfaceId = SurfaceId::ROOT;
    const RIGHT: SurfaceId = SurfaceId(2);
    const TOP: SurfaceId = SurfaceId(3);
    const BOTTOM: SurfaceId = SurfaceId(4);
    const COLORS: [[u8; 3]; 4] = [[26, 36, 50], [33, 45, 61], [15, 23, 35], [18, 86, 90]];

    fn slots() -> WindowChromeSlots {
        WindowChromeSlots::default()
            .with_top(TOP, 48.)
            .with_bottom(BOTTOM, 36.)
    }

    #[test]
    fn integrated_frame_is_opt_in_and_preserves_explicit_position() {
        use crate::session::{HostConfig, window::window_attributes};
        let mut config = HostConfig::default();
        assert!(window_attributes(&config).decorations);
        config.decorations = false;
        assert!(!window_attributes(&config).decorations);
        config.client_titlebar = true;
        config.decorations = !cfg!(target_os = "macos");
        config.position = Some([32, 64]);
        let attributes = window_attributes(&config);
        assert_eq!(attributes.decorations, cfg!(target_os = "macos"));
        assert_eq!(
            attributes.position,
            Some(winit::dpi::PhysicalPosition::new(32, 64).into())
        );
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        assert!(attributes.platform.is_some());
    }

    fn make_surface(id: SurfaceId, label: &str) -> HostedSurface {
        let mut tree = UiTree::new();
        let [r, g, b] = COLORS[id.0 as usize - 1];
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.background = Color::from_srgb8(r, g, b, 255);
                style.width = Length::Percent(100.);
                style.height = Length::Percent(100.);
                style.padding = EdgeInsets::all(Length::Px(8.));
                style.padding.start = Length::Px(16.);
                style.padding.top = Length::Px(if id == BOTTOM { 7. } else { 13. });
            }),
        );
        let text = tree
            .spawn_child(
                root,
                NodeKind::Text(label.into()),
                NodeStyle::default().with(|style| {
                    style.text_color = Color::from_srgb8(220, 234, 247, 255);
                }),
            )
            .unwrap();
        let mut store = DataStore::new();
        if id == RIGHT {
            store.path("private");
        }
        if [LEFT, RIGHT].contains(&id) {
            let path = store.path("document");
            store.replace_bindings(&tree, text, [("value".into(), path, None)]);
        }
        HostedSurface::new(tree, store, Default::default(), root)
    }

    fn session() -> (HostSession, SharedReadStore) {
        let publisher = SharedReadStore::new();
        assert!(publisher.set("document", UiValue::Str("Harbor.scene".into())));
        let mut host = HostSession::new_with_fonts(
            Default::default(),
            make_surface(LEFT, ""),
            crate::FontPolicy::BundledOnly,
        );
        host.text.register_font_bytes(ttf_noto_sans::REGULAR);
        host.set_shared_store(Some(&publisher));
        for (id, label) in [
            (RIGHT, ""),
            (
                TOP,
                "Fret Studio       File       Edit       View       Play",
            ),
            (BOTTOM, "Ready       /       2 panes       /       Saved"),
        ] {
            assert!(host.add_tab(id, make_surface(id, label), KeepLifecycle::Keep));
        }
        let split = DockNode::equal_split(
            Axis::Horizontal,
            [LEFT, RIGHT].map(|id| DockNode::tabs([ItemId::try_new(id.0).unwrap()])),
        )
        .unwrap();
        host.set_dockspace(DockLayout::single(split)).unwrap();
        host.set_window_chrome_slots(slots()).unwrap();
        (host, publisher)
    }

    #[test]
    fn overlay_guard_reports_once_per_blocking_interval_and_respects_modals() {
        use fret_core::{
            behaviors::{Layer, LayerKind, OpenPresentation},
            layout::{LayoutPass, ViewportMetrics},
        };
        struct Observer(usize);
        impl HostApp for Observer {
            fn on_error(&mut self, _: HostWindowId, error: &str) {
                assert!(error.contains("hit: .none"));
                self.0 += 1;
            }
        }
        let mut app = Observer(0);
        let (mut host, _) = session();
        host.set_window_chrome_slots(WindowChromeSlots::default().with_overlay(TOP))
            .unwrap();
        assert_eq!(host.audit_overlay_passthrough(), None);
        let mapping = SurfaceCoordinates::new([400, 300], 1., 1.).mapping();
        let dock = host.dock.as_mut().unwrap();
        let frame = dock
            .prepare(&app, &mut host.text, mapping.logical_size(), 1.)
            .unwrap();
        dock.present_for_test(frame, mapping).unwrap();
        let ui = host.surface_mut(TOP).unwrap();
        let layout = || LayoutPass::new(ViewportMetrics::new([400., 300.]));
        ui.tree.layout(layout());
        assert!(!ui.overlay_swallows_non_modal_hits([500., 300.]));
        assert_eq!(host.audit_overlay_passthrough(), Some(TOP));
        host.report_overlay_hits(&mut app);
        host.report_overlay_hits(&mut app);
        assert_eq!(app.0, 1);
        let ui = host.surface_mut(TOP).unwrap();
        ui.tree.set_reduced_motion(true);
        let dialog = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
        ui.tree
            .open_presentation(OpenPresentation::surface(
                ui.root,
                Layer::new(dialog, LayerKind::Modal),
            ))
            .unwrap();
        ui.tree.layout(layout());
        assert_eq!(host.audit_overlay_passthrough(), None);
        host.report_overlay_hits(&mut app);
        let ui = host.surface_mut(TOP).unwrap();
        assert!(ui.tree.close_layer(dialog));
        ui.tree.layout(layout());
        host.report_overlay_hits(&mut app);
        assert_eq!(app.0, 2);
    }

    #[test]
    fn overlay_guard_flags_full_window_opaque_child_under_ignore_self_root_and_exempts_modal_scrim()
    {
        use fret_core::{
            PointerFilter,
            behaviors::{Layer, LayerKind, OpenPresentation},
            layout::{LayoutPass, ViewportMetrics},
        };

        let (mut host, _) = session();
        host.set_window_chrome_slots(WindowChromeSlots::default().with_overlay(TOP))
            .unwrap();
        let mapping = SurfaceCoordinates::new([400, 300], 1., 1.).mapping();
        let dock = host.dock.as_mut().unwrap();
        let frame = dock
            .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
            .unwrap();
        dock.present_for_test(frame, mapping).unwrap();

        let layout = || LayoutPass::new(ViewportMetrics::new([400., 300.]));
        let ui = host.surface_mut(TOP).unwrap();
        // Configure overlay root as `hit: .none` (IgnoreSelf) with a small non-blocking badge.
        ui.tree
            .node_mut(ui.root)
            .unwrap()
            .edit_style(|style| style.pointer_filter = PointerFilter::IgnoreSelf)
            .unwrap();
        let child = ui
            .tree
            .spawn_child(
                ui.root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(80.);
                    style.height = Length::Px(32.);
                    style.pointer_filter = PointerFilter::Pass;
                }),
            )
            .unwrap();
        ui.tree.layout(layout());
        assert_eq!(host.audit_overlay_passthrough(), None);

        // Expanding the non-modal opaque child to fill the full client must be flagged even
        // though the overlay root itself is IgnoreSelf (`hit: .none`).
        let ui = host.surface_mut(TOP).unwrap();
        ui.tree
            .node_mut(child)
            .unwrap()
            .edit_style(|style| {
                style.position = fret_core::layout::Position::Absolute;
                style.inset = EdgeInsets::all(Length::Px(0.));
                style.width = Length::Percent(100.);
                style.height = Length::Percent(100.);
            })
            .unwrap();
        ui.tree.layout(layout());
        assert_eq!(host.audit_overlay_passthrough(), Some(TOP));

        // Opening a genuine modal layer (e.g. a modal dialog with a full-window scrim) must
        // remain exempt while active, and flag again once closed if the non-modal blocker remains.
        let ui = host.surface_mut(TOP).unwrap();
        ui.tree.set_reduced_motion(true);
        let scrim = ui.tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.);
                style.height = Length::Percent(100.);
                style.pointer_filter = PointerFilter::Stop;
            }),
        );
        ui.tree
            .open_presentation(OpenPresentation::surface(
                ui.root,
                Layer::new(scrim, LayerKind::Modal),
            ))
            .unwrap();
        ui.tree.layout(layout());
        assert_eq!(host.audit_overlay_passthrough(), None);

        let ui = host.surface_mut(TOP).unwrap();
        assert!(ui.tree.close_layer(scrim));
        ui.tree.layout(layout());
        assert_eq!(host.audit_overlay_passthrough(), Some(TOP));
    }

    #[test]
    fn moved_window_breaks_a_double_click_at_the_same_client_position() {
        use crate::{HostCommand, HostConfig, TitlebarState};
        use fret_core::InputDeviceId;
        use std::time::{Duration, Instant};
        use winit::{dpi::PhysicalPosition, event::WindowEvent};
        let mut state = TitlebarState::new(HostWindowId::PRIMARY, &HostConfig::default());
        let start = Instant::now();
        let click = |state: &mut TitlebarState, ms| {
            state.empty_press(
                InputDeviceId::DEFAULT,
                [100., 20.],
                start + Duration::from_millis(ms),
                (Default::default(), 1),
            )
        };
        state.observe_geometry(&WindowEvent::Moved(PhysicalPosition::new(10, 10)));
        assert!(matches!(
            click(&mut state, 0),
            Some(HostCommand::DragWindow { .. })
        ));
        state.observe_geometry(&WindowEvent::Moved(PhysicalPosition::new(60, 10)));
        assert!(matches!(
            click(&mut state, 100),
            Some(HostCommand::DragWindow { .. })
        ));
        assert!(matches!(
            click(&mut state, 200),
            Some(HostCommand::SetMaximized { .. })
        ));
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    #[test]
    fn operable_splitter_and_drawer_own_their_edge_intersections() {
        use crate::{HostConfig, TitlebarPlatform, TitlebarState};
        use dockspace::{DockRoot, DockSide, DockSurface, EdgeDockSpec, RootId};
        use fret_core::{PointerButton, PointerId, input::PointerPhase};
        let (mut host, _) = session();
        let item = |id: SurfaceId| DockNode::pane(ItemId::try_new(id.0).unwrap());
        let split = DockNode::equal_split(Axis::Horizontal, [item(LEFT), item(RIGHT)]).unwrap();
        let surface =
            DockSurface::new(DOCK_SURFACE, DockRoot::new(RootId::const_new::<1>(), split))
                .with_edge_dock(EdgeDockSpec::new(
                    DockSide::Left,
                    DockRoot::new(RootId::const_new::<2>(), item(TOP)),
                    160.,
                ));
        host.set_window_chrome_slots(Default::default()).unwrap();
        host.set_dockspace(DockLayout::new([surface]).unwrap())
            .unwrap();
        host.present_dock_layout(&(), SurfaceCoordinates::new([800, 400], 1., 1.))
            .unwrap();
        let frame = &host
            .dock
            .as_ref()
            .unwrap()
            .presented
            .as_ref()
            .unwrap()
            .surface;
        let layout = frame.layout();
        let split = layout
            .all_splitters()
            .next()
            .unwrap()
            .draw_bounds
            .center()
            .x();
        let drawer = layout.edge_docks[0].resize_handle.unwrap().center().x();
        let points = [split, drawer].map(|x| LogicalPoint::new(x, 2.).unwrap());
        assert!(matches!(
            frame.hit_test(points[0]),
            Some(SurfaceHit::Splitter { .. })
        ));
        assert!(matches!(
            frame.hit_test(points[1]),
            Some(SurfaceHit::EdgeDockResize { .. })
        ));
        let mut config = HostConfig::new("test", 800, 400);
        config.client_titlebar = true;
        let mut state = TitlebarState::new(HostWindowId::PRIMARY, &config)
            .with_platform(TitlebarPlatform::Windows);
        for point in points {
            for phase in [
                PointerPhase::Move([0.; 2]),
                PointerPhase::Down(PointerButton::Primary),
            ] {
                let event = phase.at(PointerId::Mouse, [point.x() as f32, point.y() as f32]);
                let (response, command) = host
                    .dispatch_titlebar_input(&mut (), &mut state, &event, std::time::Instant::now())
                    .unwrap();
                assert!(!response.consumed && command.is_none());
                assert_eq!(state.resize_cursor(), None);
            }
        }
    }

    #[test]
    fn shared_publication_reaches_both_dock_panes_and_respects_private_edits() {
        let (mut host, publisher) = session();
        let key = |ui: &HostedSurface| ui.store.find_path("document").unwrap();
        let left = key(&host.surfaces[&LEFT].0);
        let right = key(&host.surfaces[&RIGHT].0);
        assert_ne!(left, right);
        assert!(publisher.set("document", UiValue::Str("Bridge.scene".into())));
        for id in [LEFT, RIGHT] {
            let ui = &mut host.surfaces.get_mut(&id).unwrap().0;
            assert_eq!(ui.store.flush(&mut ui.tree).bindings_evaluated, 1);
            assert_eq!(
                ui.tree
                    .text_content(ui.tree.children(ui.root)[0])
                    .unwrap()
                    .as_str(),
                "Bridge.scene"
            );
        }
        let ui = &mut host.surfaces.get_mut(&LEFT).unwrap().0;
        assert!(ui.store.set(left, UiValue::Str("Pinned".into())));
        assert_eq!(ui.store.flush(&mut ui.tree).bindings_evaluated, 1);
        assert!(publisher.set("document", UiValue::Str("Quay.scene".into())));
        assert_eq!(ui.store.flush(&mut ui.tree).bindings_evaluated, 0);
        assert!(ui.store.unset(left));
        let ui = &mut host.surfaces.get_mut(&RIGHT).unwrap().0;
        assert_eq!(ui.store.flush(&mut ui.tree).bindings_evaluated, 1);
        assert_eq!(
            ui.store.get(right),
            Some(&UiValue::Str("Quay.scene".into()))
        );
    }

    #[test]
    fn chrome_tracks_resize_hit_edges_and_detachment() {
        let (mut host, _) = session();
        assert!(
            host.set_window_chrome_slots(slots().with_bottom(LEFT, 20.))
                .is_err()
        );
        assert!(
            host.set_window_chrome_slots(slots().with_bottom(TOP, 20.))
                .is_err()
        );
        assert!(
            host.set_window_chrome_slots(slots().with_bottom(BOTTOM, f32::NAN))
                .is_err()
        );
        assert_eq!(
            slots().work_rect([800., 400.]),
            Rect::new(0., 48., 800., 316.)
        );
        for (height, top, bottom) in [
            (400, 48., 36.),
            (64, 48., 16.),
            (30, 30., 0.),
            (500, 48., 36.),
        ] {
            let mapping = SurfaceCoordinates::new([800, height], 1., 1.).mapping();
            let dock = host.dock.as_mut().unwrap();
            let frame = dock
                .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
                .unwrap();
            assert_eq!(frame.layout().bounds.y(), top);
            assert_eq!(frame.layout().bounds.height(), height as f64 - top - bottom);
            dock.present_for_test(frame, mapping).unwrap();
            assert_eq!(dock.mouse_pane_hit([12., 7.]), Some((TOP, [12., 7.])));
            if bottom > 0. {
                assert_eq!(
                    dock.mouse_pane_hit([12., height as f32 - bottom as f32]),
                    Some((BOTTOM, [12., 0.]))
                );
            } else {
                assert!(dock.placement(BOTTOM).is_none());
            }
            if height <= 84 {
                assert!(dock.placement(LEFT).is_none());
                assert!(dock.placement(RIGHT).is_none());
            } else {
                for id in [LEFT, RIGHT] {
                    let rect = dock.placement(id).unwrap().layout_bounds;
                    assert!(rect.y > 48.);
                    assert_eq!(rect.y + rect.height, height as f32 - 36.);
                    assert_eq!(
                        dock.mouse_pane_hit([rect.x + 12., rect.y + 8.]),
                        Some((id, [12., 8.]))
                    );
                }
            }
        }
        host.set_window_chrome_slots(WindowChromeSlots::default())
            .unwrap();
        assert!(host.dock.as_ref().unwrap().placement(TOP).is_some());
        let dock = host.dock.as_mut().unwrap();
        let mapping = SurfaceCoordinates::new([800, 500], 1., 1.).mapping();
        let frame = dock
            .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
            .unwrap();
        dock.present_for_test(frame, mapping).unwrap();
        assert!(host.window_for_surface(TOP).is_none());
        assert!(host.window_for_surface(BOTTOM).is_none());
    }

    #[test]
    fn keyed_workspace_restore_preserves_slots_outside_the_dock_document() {
        let (mut host, _) = session();
        let mut keys = ItemKeyMap::new();
        let _reserved = keys.ensure_item("reserved");
        let _other = keys.ensure_item("other");
        let pane = keys.ensure_item("scene");
        assert_eq!(pane.get(), TOP.0);
        host.set_dockspace_document(
            DockLayout::single(DockNode::tabs([pane])),
            keys,
            [(pane, LEFT)],
        )
        .unwrap();
        let workspace = host.snapshot_workspace().unwrap();
        for restore in [false, true] {
            if restore {
                host.restore_dockspace_document(&workspace, |key| (key == "scene").then_some(LEFT))
                    .unwrap();
            }
            let dock = host.dock.as_mut().unwrap();
            let mapping = SurfaceCoordinates::new([1600, 800], 2., 1.).mapping();
            let frame = dock
                .prepare(&(), &mut host.text, mapping.logical_size(), mapping.scale())
                .unwrap();
            dock.present_for_test(frame, mapping).unwrap();
            assert_eq!(dock.mouse_pane_hit([10., 6.]), Some((TOP, [10., 6.])));
            assert_eq!(dock.mouse_pane_hit([10., 370.]), Some((BOTTOM, [10., 6.])));
            assert_ne!(dock.bound_item(TOP), dock.bound_item(LEFT));
            assert!(dock.placement(LEFT).is_some());
            assert!(dock.show(TOP).is_err());
            assert_eq!(host.snapshot_workspace().unwrap(), workspace);
        }
    }

    #[test]
    fn fractional_bar_edges_agree_with_dock_and_desktop_drag() {
        let (mut host, _) = session();
        host.set_window_chrome_slots(slots().with_top(TOP, 48.3).with_bottom(BOTTOM, 36.7))
            .unwrap();
        let dock = host.dock.as_mut().unwrap();
        let frame = dock.prepare(&(), &mut host.text, [800., 400.], 1.).unwrap();
        let [Some(top), Some(bottom)] = frame.bars else {
            panic!("both bars visible")
        };
        let bounds = frame.layout().bounds;
        assert_eq!(bounds.y(), f64::from(top.clip.height));
        assert_eq!(bounds.max().y(), f64::from(bottom.clip.y));
        for (y, bar) in [
            (top.clip.height.next_down(), Some(top)),
            (top.clip.height, None),
            (bottom.clip.y.next_down(), None),
            (bottom.clip.y, Some(bottom)),
        ] {
            let point = LogicalPoint::new(12., y.into()).unwrap();
            let (hover, chrome) = frame.classify_drag(point);
            assert_eq!(chrome, bar.is_some());
            assert_eq!(hover.is_some(), bar.is_none());
            assert_eq!(frame.bar_hit(point).map(|hit| hit.0), bar);
            if let Some(bar) = bar {
                assert_eq!(frame.pane_hit(point).unwrap().0, bar);
            }
        }
    }

    #[test]
    fn keyed_bottom_capture_survives_top_changes_and_dropped_frames() {
        use fret_core::{InputDeviceId, PointerButton, PointerId};
        let (mut host, _) = session();
        let mut keys = ItemKeyMap::new();
        let pane = keys.ensure_item("doc");
        host.set_dockspace_document(
            DockLayout::single(DockNode::tabs([pane])),
            keys,
            [(pane, LEFT)],
        )
        .unwrap();
        let bottom = WindowChromeSlots::default().with_bottom(BOTTOM, 36.);
        let mapping = SurfaceCoordinates::new([800, 400], 1., 1.).mapping();
        let contact = (InputDeviceId(1), PointerId::Mouse);
        let mut previous = None;
        for config in [bottom, slots(), bottom] {
            host.set_window_chrome_slots(config).unwrap();
            let dock = host.dock.as_mut().unwrap();
            let frame = dock
                .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
                .unwrap();
            if let Some(item) = previous {
                assert_eq!(dock.bound_item(BOTTOM), Some(item));
                assert!(dock.captures.contains_key(&contact));
                assert_eq!(dock.placement(TOP).is_some(), config == bottom);
            }
            dock.present_for_test(frame, mapping).unwrap();
            let item = dock.bound_item(BOTTOM).unwrap();
            if let Some(previous) = previous {
                assert_eq!(previous, item);
            } else {
                dock.update_pane_capture(contact, item, [2., 3.], Some(PointerButton::Primary));
            }
            assert_eq!(dock.captures[&contact].pane.placement.item, item);
            previous = Some(item);
        }
        host.set_window_chrome_slots(WindowChromeSlots::default())
            .unwrap();
        let dock = host.dock.as_mut().unwrap();
        let candidate = dock
            .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
            .unwrap();
        drop(candidate);
        assert_eq!(dock.mouse_pane_hit([12., 370.]), Some((BOTTOM, [12., 6.])));
        assert!(dock.captures.contains_key(&contact));
    }

    #[cfg(feature = "backend-cpu")]
    #[test]
    fn dock_composite_preflight_is_monotone_and_isolated() {
        use crate::DockCaptureLimits;
        #[derive(Default)]
        struct Probe(usize);
        impl HostApp for Probe {
            fn dock_environment(&mut self, _: &crate::HostEnvironment) {
                self.0 += 1;
            }
        }
        let limits = DockCaptureLimits::default();
        let tight = limits.tighten(800, 800 * 400 * 4);
        assert_eq!(tight.tighten(u32::MAX, usize::MAX), tight);
        assert_eq!(
            tight.tighten(64, usize::MAX).max_rgba_bytes(),
            800 * 400 * 4
        );
        assert_eq!(tight.tighten(u32::MAX, 32).max_edge(), 800);
        for scale in [0., -1., f64::NAN, f64::INFINITY] {
            assert!(limits.validate([1, 1], scale).is_err());
        }
        let (mut host, _) = session();
        let mut app = Probe::default();
        let dock = host.dock.as_mut().unwrap();
        let mapping = SurfaceCoordinates::new([600, 320], 1., 1.).mapping();
        let frame = dock
            .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
            .unwrap();
        dock.present_for_test(frame, mapping).unwrap();
        let reveal = dock.bound_item(LEFT);
        dock.pending_reveal = reveal;
        let before = dock.placement(LEFT).unwrap();
        let unchanged = |host: &HostSession| {
            let dock = host.dock.as_ref().unwrap();
            assert_eq!(dock.pending_reveal, reveal);
            assert_eq!(dock.presented.as_ref().unwrap().mapping, mapping);
            assert_eq!(dock.placement(LEFT), Some(before));
        };
        for (size, budget) in [
            ([0, 1], limits),
            ([1, 0], limits),
            ([65_536; 2], limits),
            ([u32::MAX; 2], limits),
            ([16_385, 1], limits),
            ([4097, 4096], limits),
            ([801, 1], tight),
            ([800, 401], tight),
        ] {
            assert!(
                host.capture_dock_composite_with_limits(
                    &mut app,
                    SurfaceCoordinates::new(size, 1., 1.),
                    budget
                )
                .is_err()
            );
            assert_eq!(app.0, 0);
            unchanged(&host);
        }
        let image = host
            .capture_dock_composite_with_limits(
                &mut app,
                SurfaceCoordinates::new([800, 400], 1., 1.),
                tight,
            )
            .unwrap();
        assert_eq!(image.rgba().len(), tight.max_rgba_bytes());
        assert_eq!(app.0, 1);
        unchanged(&host);
    }

    #[cfg(feature = "backend-cpu")]
    #[test]
    fn studio_dock_chrome_composites() {
        struct App;
        impl HostApp for App {
            fn pane_title(&self, id: SurfaceId) -> Option<&str> {
                Some(if id == LEFT { "Hierarchy" } else { "Inspector" })
            }
        }
        let (mut host, _) = session();
        let mut images = Vec::new();
        for palette in [
            DockChromeTheme::studio_dark(),
            DockChromeTheme::studio_slate_dark(),
            DockChromeTheme::studio_light(),
            DockChromeTheme::studio_high_contrast(),
        ] {
            host.set_dock_chrome(Some(palette), DockMetrics::default())
                .unwrap();
            let image = host
                .capture_dock_composite(&mut App, SurfaceCoordinates::new([600, 220], 1., 1.))
                .unwrap();
            assert!(
                images
                    .chunks_exact(image.rgba().len())
                    .all(|previous| previous != image.rgba())
            );
            images.extend_from_slice(image.rgba());
        }
        if let Some(path) = std::env::var_os("FRET_STUDIO_CHROME_PNG") {
            let mut encoder = png::Encoder::new(std::fs::File::create(path).unwrap(), 600, 880);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&images)
                .unwrap();
        }
    }

    #[cfg(feature = "backend-cpu")]
    #[test]
    fn dock_chrome_composite() {
        struct App;
        impl HostApp for App {
            fn pane_title(&self, id: SurfaceId) -> Option<&str> {
                Some(if id == LEFT { "Hierarchy" } else { "Inspector" })
            }
        }
        let (mut host, _) = session();
        host.set_window_chrome_slots(slots().with_client_titlebar(Default::default()))
            .unwrap();
        let mut palette = DockChromeTheme::dark();
        palette.chrome = Color::from_srgb8(41, 55, 74, 255);
        palette.selected = Color::from_srgb8(54, 77, 104, 255);
        host.set_dock_chrome(Some(palette), DockMetrics::default())
            .unwrap();
        let coordinates = SurfaceCoordinates::new([800, 400], 1., 1.);
        let image = host.capture_dock_composite(&mut App, coordinates).unwrap();
        assert_eq!(image.size(), [800, 400]);
        assert_eq!(
            image,
            host.capture_dock_composite(&mut App, coordinates).unwrap()
        );
        assert!(host.dock.as_ref().unwrap().presented.is_none());
        if let Some(path) = std::env::var_os("FRET_DOCK_CHROME_PNG") {
            let mut encoder = png::Encoder::new(std::fs::File::create(path).unwrap(), 800, 400);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(image.rgba())
                .unwrap();
        }
        let pixel = |x: usize, y: usize| {
            let offset = (800 * y + x) * 4;
            &image.rgba()[offset..offset + 4]
        };
        for x in [0, 398, 799] {
            for y in [0, 47] {
                assert_eq!(pixel(x, y), [15, 23, 35, 255]);
            }
            for y in [364, 399] {
                assert_eq!(pixel(x, y), [18, 86, 90, 255]);
            }
        }
        let dock = host.dock.as_mut().unwrap();
        let frame = dock
            .prepare(&App, &mut host.text, [800., 400.], 1.)
            .unwrap();
        for id in [LEFT, RIGHT] {
            let pane = frame.placement(dock.bound_item(id).unwrap()).unwrap();
            let x = pane.layout_bounds.x as usize + 4;
            let y = pane.layout_bounds.y as usize;
            let [r, g, b] = COLORS[id.0 as usize - 1];
            assert_eq!(pixel(x, 48), [96, 165, 250, 255]);
            assert_eq!(pixel(x, 50), [54, 77, 104, 255]);
            assert_eq!(pixel(x, y - 1), [54, 77, 104, 255]);
            assert_eq!(pixel(x, y), [r, g, b, 255]);
            assert_eq!(pixel(x, 363), [r, g, b, 255]);
        }
        assert_eq!(pixel(400, 200), [129, 133, 139, 255]);
    }

    #[test]
    fn pending_overlay_slot_reserves_surface_against_same_batch_open_window() {
        use crate::session::{
            HostConfig,
            driver::{Driver, native_shutdown::NoWindows},
            window::{WindowOptions, window_attributes},
        };

        const OVERLAY: SurfaceId = SurfaceId(5);
        let (mut host, _publisher) = session();
        assert!(host.add_tab(OVERLAY, make_surface(LEFT, "Overlay"), KeepLifecycle::Keep));
        let mut driver = Driver::new(host, ());
        driver
            .set_window_chrome_slots(&NoWindows, slots().with_overlay(OVERLAY))
            .unwrap();

        // Staged slot is reserved for presentation admission before the first redraw,
        // while committed visibility queries remain strictly on committed slots.
        assert!(
            driver
                .session
                .dock
                .as_ref()
                .unwrap()
                .reserves_chrome_surface(OVERLAY)
        );
        assert!(driver.session.surface_is_reserved_for_presentation(OVERLAY));
        assert_eq!(driver.session.overlay_surface(), None);

        let config = HostConfig::default();
        let err = driver
            .open_independent(
                &NoWindows,
                OVERLAY,
                HostWindowId(2),
                window_attributes(&config),
                WindowOptions::from(&config),
            )
            .unwrap_err();
        assert!(matches!(err, HostError::SurfaceAlreadyPresented(OVERLAY)));
    }
}
