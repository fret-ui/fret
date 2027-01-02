//! Bridges `dockspace`, `dockspace_chrome`, and `dockspace_host` to retained Fret panes.
//!
//! Hostless across native desktop and `wasm32-unknown-unknown`: the caller owns frame time,
//! pane runtimes, GPU/CPU presentation, and native window lifecycle.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub use dockspace;
pub use dockspace::{
    FloatingTitleTarget, PlacementOptions, ResolvedPlacement, resolve_tab_gap_index,
};
pub use dockspace_chrome;
pub use dockspace_chrome::{
    ContentSlotSpec, EdgeStripHit, PopupMenuConfig, PopupPlacementRequest, SolvedContentSlots,
    SolvedEdgeStrip, SolvedHeader, TabStripConfigPatch, reveal_scroll_offset, solve_content_slots,
    solve_popup_placement,
};
pub use dockspace_host;

pub mod a11y;
pub mod chrome;
pub mod input;
pub mod measure;
pub mod menus;
pub mod native;
pub mod paint;
pub mod pane;
mod panels;
pub use panels::{
    PanelArchive, PanelArchiveError, PanelArchiveLimits, PanelDocument, PanelRegistry, PanelSlots,
    PanelState, PreparedPanel,
};
mod studio;
pub use studio::StudioChromeTokens;
pub mod surface;
pub mod tab_bar;
pub mod theme;
pub mod workspace;

pub use a11y::{
    A11yActionOwner, A11yIdentity, A11yLabelHint, A11yNode, A11yRole, A11ySurfaceUnzoomFallback,
    A11yTree, DockA11yProjection, StripControlKind, stable_a11y_id, stable_header_action_id,
};
pub use chrome::{
    ChromeHit, DockHeaderActionVisual, DockTabDecoration, DockTitles, DockVisuals, HeaderVisuals,
    TabMeta, strip_config,
};
pub use dockspace_chrome::{AutoScrollConfig, AutoScrollStep};
pub use dockspace_host::actions::DockAction;
pub use dockspace_host::drag::{DragPillDescriptor, DragPillOptions};
pub use dockspace_host::focus::{FocusCommand, FocusIntent, FocusNavigator};
pub use dockspace_host::timing::FrameDemand;
pub use fret_base::RowKey;
pub use input::{
    DockInputController, DockInputOutcome, DockPointerButton, DockPress, PaneCapture, PointerRoute,
    TabSpringLoad, activate_tab,
};
pub use measure::{PaneMetrics, StaticMetrics, TabLabelMeasurer, TabStripMeasurer, TabTextNodes};
pub use menus::{
    DefaultMenuHostPolicy, DisabledPolicy, DockMenuDispatch, DrawerMenuStyle, MenuHostPolicy,
    MenuItem, MenuItemRole, MenuOptions, MenuSection, MenuTarget, build_context_menu,
    default_menu_label, execute_dock_action, menu_sections_to_ui_value,
};
pub use paint::{
    ChromeFrame, ChromePaint, DOCKSPACE_TAG, DOCKSPACE_TAGS, DockPainter, DockspaceOverlay,
    DragPillOverlay, DrawListComposeError, DrawListDockPainter, compose_pane, compose_surface,
    default_action_icon, paint_surface,
};
pub use pane::{PanePlacement, PointerClearance};
pub use surface::{
    DockChromeState, FloatingHeader, PresentedTab, SolvedOpenPopup, SolvedSurface, SurfaceHit,
};
pub use tab_bar::{
    DockReorderEdge, DockTabBarAction, DockTabBarMount, DockTabBarProjection,
    DockTabBarProjectionError, DockTabBarSchema, DockTabBarTab,
};
pub use theme::{
    DockChromeTheme, DockMetrics, DockTabIndicatorPlacement, contrast_ratio, finite_extent,
    sanitize_color,
};
pub use workspace::{WorkspaceError, WorkspaceManager};
