//! Native docking state, chrome and workspace integration.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Instant,
};

use dockspace::LayoutDirection;
use dockspace::{
    ClosePolicy, DockLayout, DockPolicy, Dockspace, ExternalKey, ItemId, ItemKeyMap, LogicalPoint,
    LogicalRect, LogicalSize, SurfaceId as DockSurfaceId, TabKey,
};
use fret_core::{PointerId, input::InputDeviceId, text::TextLayoutCache};
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_dockspace::TabLabelMeasurer;
use fret_dockspace::dockspace_chrome::{HeaderActionId, HeaderActionSlot};
use fret_dockspace::dockspace_host::prelude::CloseCoordinator;
use fret_dockspace::{
    DockChromeState, DockInputController, PaneCapture, PanePlacement, SolvedSurface, StaticMetrics,
};
use fret_render::Color;
use fret_render::{DrawList, SurfaceMapping};
use winit::window::Theme;

use super::{
    CloseDecision, HostApp, HostError, HostSession, HostWindowId, SurfaceId, Surfaces,
    input::PhysicalPress, window::sample_accessibility_scroll,
};

#[path = "window_chrome.rs"]
mod window_chrome;
use window_chrome::ChromeBindings;
pub(super) use window_chrome::SolvedWindow;
pub use window_chrome::WindowChromeSlots;

#[path = "native_dock.rs"]
pub(super) mod native_dock;

mod accessibility;
mod chrome;
mod interaction;
mod layout;
mod panes;
mod theme;
mod workspace;

use accessibility::dock_rect;
pub(super) use accessibility::{
    DockA11yChrome, DockAccessibility, DockChromeAction, DockModalScope,
};
pub(super) use chrome::DockTitles;
pub use chrome::{DockHeaderActionVisual, DockTabDecoration};
use chrome::{HeaderVisuals, strip_config};
pub(super) use interaction::DockPaneCapture;
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use theme::finite_extent;
pub use theme::{DockChromeTheme, DockMetrics, DockTabIndicatorPlacement};
pub use workspace::UnknownPanePolicy;

pub(super) const DOCK_SURFACE: DockSurfaceId = DockSurfaceId::const_new::<1>();
pub(super) type DockContact = (InputDeviceId, PointerId);

pub(super) fn sanitize_color(color: Color) -> Color {
    let channel = |value: f32| if value.is_finite() { value } else { 0.0 };
    let alpha = if color.a.is_finite() {
        color.a.clamp(0.0, 1.0)
    } else {
        0.0
    };
    Color::from_linear(channel(color.r), channel(color.g), channel(color.b), alpha)
}

#[derive(Clone, Default)]
pub(super) struct DockVisuals {
    pub(super) tabs: HashMap<ItemId, DockTabDecoration>,
    actions: Arc<HeaderVisuals>,
    changed_tabs: HashSet<ItemId>,
}

pub(super) struct PaneAccessibility {
    pub(super) bridge: crate::a11y::Accessibility,
    sampled_at: Option<Instant>,
    published_tree: Option<accesskit::TreeId>,
}

pub(super) fn dock_metrics() -> StaticMetrics {
    LogicalSize::new(96.0, 68.0).map_or_else(
        |_| StaticMetrics::default(),
        StaticMetrics::with_min_pane_size,
    )
}

#[derive(Default)]
#[cfg_attr(
    not(any(test, feature = "backend-cpu", feature = "backend-wgpu")),
    allow(dead_code)
)]
struct DockSolveCache {
    items: Vec<ItemId>,
    version: Option<u64>,
    metrics: fret_dockspace::PaneMetrics,
    solved: Option<CachedSurface>,
}
#[cfg_attr(
    not(any(test, feature = "backend-cpu", feature = "backend-wgpu")),
    allow(dead_code)
)]
struct CachedSurface {
    frame: SolvedSurface,
    chrome: DockChromeState,
    policy: DockPolicy,
    scale: f32,
}

pub(super) struct DockContainer {
    #[allow(dead_code)]
    solve_cache: DockSolveCache,
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    admission: dockspace::SolveBuffers,
    slots: ChromeBindings,
    pending_slots: ChromeBindings,
    reported_overlay: Option<SurfaceId>,
    pub(super) dock: Dockspace,
    pub(super) chrome: DockChromeState,
    pub(super) input: DockInputController,
    // Cancelling a dock manipulation must preserve another device's middle press.
    pub(super) middle_input: DockInputController,
    pub(super) keys: Option<ItemKeyMap>,
    pub(super) bindings: HashMap<ItemId, SurfaceId>,
    items: HashMap<SurfaceId, ItemId>,
    pub(super) presented: Option<DockPresentation>,
    pane_presentations: HashMap<ItemId, PanePresentation>,
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    presentation_epoch: u64,
    pub(super) list: DrawList,
    #[cfg(feature = "backend-cpu")]
    pub(super) cpu_damage: super::driver::dock_damage::DockDamage,
    pub(super) titles: DockTitles,
    metrics: DockMetrics,
    pub(super) swallowed_release: HashSet<DockContact>,
    pub(super) resize_keys: HashSet<Result<fret_core::input::PhysicalKey, fret_core::KeyCode>>,
    pub(super) saved_focus: Option<(SurfaceId, fret_core::OccupantId)>,
    pub(super) hovered: HashMap<DockContact, ItemId>,
    pub(super) captures: HashMap<DockContact, DockPaneCapture>,
    pub(super) dock_presses: HashSet<DockContact>,
    pub(super) middle_press: Option<DockContact>,
    pub(super) physical_presses: HashMap<DockContact, PhysicalPress>,
    pub(super) file_target: Option<(SurfaceId, [f32; 2])>,
    pub(super) scroll: super::driver::DockScroll,
    pub(super) gestures: super::driver::DockGestures,
    pub(super) pending_focus: Option<ItemId>,
    pub(super) pending_reveal: Option<ItemId>,
    pub(super) popup_highlight: Option<TabKey>,
    pub(super) reveal_popup_highlight: bool,
    theme: Option<DockChromeTheme>,
    close: CloseCoordinator,
    pub(super) pending_closes: Vec<dockspace::ClosePlan>,
    pub(super) input_clock: std::time::Instant,
    pub(super) a11y: DockAccessibility,
    pub(super) closing: HashSet<SurfaceId>,
    pub(super) native: native_dock::NativeDock,
    #[cfg(feature = "backend-wgpu")]
    pub(super) slot_placements: Vec<(SurfaceId, u32)>,
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) staged_panes: super::scheduling::StagedDockPanes,
}

pub(super) struct DockPresentation {
    pub(super) surface: SolvedWindow,
    pub(super) mapping: SurfaceMapping,
}

struct PanePresentation {
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    placement: PanePlacement,
    generation: u64,
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    last_seen: u64,
}

#[cfg(test)]
mod chrome_tests;
