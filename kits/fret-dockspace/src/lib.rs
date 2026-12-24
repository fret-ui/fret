//! Bridges `dockspace` and `dockspace_chrome` to retained Fret panes.
//!
//! The caller owns frame time, pane runtimes, rendering, and native window lifecycle.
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

pub mod input;
pub mod measure;
pub mod native;
pub mod paint;
mod panels;
pub use panels::{
    PanelArchive, PanelArchiveError, PanelArchiveLimits, PanelDocument, PanelRegistry, PanelSlots,
    PanelState, PreparedPanel,
};
pub mod pane;
mod studio;
pub use studio::StudioChromeTokens;
pub mod surface;
pub mod tab_bar;
pub mod workspace;

pub use input::{
    DockInputController, DockInputOutcome, DockPointerButton, DockPress, PaneCapture, PointerRoute,
    TabSpringLoad, activate_tab,
};
pub use measure::{PaneMetrics, StaticMetrics, TabLabelMeasurer, TabTextNodes};
pub use paint::{DockPainter, paint_surface};
pub use pane::{PanePlacement, PointerClearance};
pub use surface::{
    DockChromeState, FloatingHeader, PresentedTab, SolvedOpenPopup, SolvedSurface, SurfaceHit,
};
pub use tab_bar::{
    DockReorderEdge, DockTabBarAction, DockTabBarProjection, DockTabBarProjectionError,
    DockTabBarTab,
};
pub use workspace::{WorkspaceError, WorkspaceManager};
