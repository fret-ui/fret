//! Native windows, shared renderer resources, and per-window input and presentation state.

#[cfg(feature = "external-driver")]
pub mod automation;
#[cfg(test)]
#[path = "test_support/bundle_fixture.rs"]
mod bundle_fixture;
mod clipboard;
mod commands;
#[cfg(feature = "backend-cpu")]
mod cpu;
#[cfg(feature = "devtools")]
use crate::devtools_skin;
mod docking;
mod driver;
mod environment;
mod files;
mod fonts;
pub use docking::{
    DockChromeTheme, DockHeaderActionVisual, DockMetrics, DockTabDecoration,
    DockTabIndicatorPlacement, UnknownPanePolicy, WindowChromeSlots,
};
pub use fonts::FontPolicy;
pub use fret_dockspace::StudioChromeTokens;
#[cfg(feature = "backend-wgpu")]
mod gpu;
mod input;
mod inspection;
#[cfg(feature = "devtools")]
mod inspector;
mod key;
#[cfg(target_os = "windows")]
mod modal_redraw;
#[cfg(target_os = "windows")]
pub use modal_redraw::ModalRedraw;
#[cfg(test)]
#[path = "test_support/mount_delta.rs"]
mod mount_delta_tests;
mod mounts;
mod scheduling;
#[cfg(feature = "devtools")]
pub use fret_devtools::{PaneWakeReason, PaneWakeStats};
pub use scheduling::PaneScheduling;
#[cfg(test)]
#[path = "test_support/native_backend.rs"]
mod native_backend_tests;
mod popup;
mod popup_bridge;
mod window;

pub use crate::HostBackend;
pub use clipboard::{
    ClipboardError, ClipboardImage, ClipboardOffer, ClipboardPayload, ClipboardService,
};
#[cfg(feature = "backend-cpu")]
pub use cpu::SharedCpuContext;

#[cfg(feature = "backend-cpu")]
/// Physical edge and uncompressed RGBA8 output limits for a dock capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockCaptureLimits {
    max_edge: u32,
    max_rgba_bytes: usize,
}

#[cfg(feature = "backend-cpu")]
impl Default for DockCaptureLimits {
    fn default() -> Self {
        Self {
            max_edge: 16_384,
            max_rgba_bytes: 64 * 1024 * 1024,
        }
    }
}

#[cfg(feature = "backend-cpu")]
impl DockCaptureLimits {
    /// Maximum width or height of a captured image in pixels.
    pub fn max_edge(self) -> u32 {
        self.max_edge
    }
    /// Maximum size of the decoded RGBA buffer in bytes.
    pub fn max_rgba_bytes(self) -> usize {
        self.max_rgba_bytes
    }

    /// Applies stricter caps. Neither limit can increase.
    #[must_use]
    pub fn tighten(self, edge: u32, bytes: usize) -> Self {
        let Self {
            max_edge,
            max_rgba_bytes,
        } = self;
        Self {
            max_edge: max_edge.min(edge),
            max_rgba_bytes: max_rgba_bytes.min(bytes),
        }
    }

    fn validate(self, [width, height]: [u32; 2], scale: f64) -> Result<(), HostError> {
        let Self {
            max_edge,
            max_rgba_bytes,
        } = self;
        let bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4));
        if !scale.is_finite()
            || scale <= 0.
            || width.max(height) > max_edge
            || !matches!(bytes, Some(n) if n > 0 && n <= max_rgba_bytes)
        {
            return Err(crate::CpuPresentError::BufferSize.into());
        }
        Ok(())
    }
}

#[cfg(feature = "backend-cpu")]
/// Tightly packed RGBA8 sRGB pixels, with the origin at the upper left.
#[derive(Debug, PartialEq, Eq)]
pub struct DockComposite {
    size: [u32; 2],
    rgba: Vec<u8>,
}

#[cfg(feature = "backend-cpu")]
impl DockComposite {
    /// Composite width and height in pixels.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }
    /// Borrow the composite RGBA pixels.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }
    /// Consume the composite and return its RGBA buffer.
    pub fn into_rgba(self) -> Vec<u8> {
        self.rgba
    }
}

pub use environment::HostEnvironment;
pub use fret_base::UiSurfaceRuntime;
pub use fret_core::input::LockOwner;
#[cfg(feature = "vello")]
pub use gpu::VectorFrame;
#[cfg(feature = "backend-wgpu")]
pub use gpu::{DeviceErrorState, SharedGpuConfig, SharedGpuContext};
pub use input::native_ime_window_event;
pub use inspection::BundleStyleProperty;
pub use key::{NativeKey, gamepad_button_key};
pub use popup::{NativePopup, NativePopupPolicy, PopupOpening};
pub use popup_bridge::{
    ActiveMenuBarPopup, AnchoredMenuPopup, MenuPopupBridge, MenuPopupFallback,
    MenuPopupPresentation,
};
pub use window::{
    BuiltinTextTarget, ContinuousGrab, ContinuousGrabMode, CursorGrab, SurfaceCoordinates,
};
pub use window::{
    ClientTitlebarConfig, LivePopoutTitlebar, PopoutHitTestRegistration, PopoutTitlebar,
    PopoutWindowState, TitlebarHitZone, TitlebarPlatform, TitlebarSafeInsets, TitlebarState,
    frameless_resize_direction, resize_direction_cursor,
};
pub use winit::icon::Icon;
pub use winit::monitor::Fullscreen;
pub use winit::window::{ResizeDirection, UserAttentionType, WindowLevel};

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Instant;

use accesskit::TreeId;
use accesskit_xplat::WindowEvent as AccessEvent;
use fret_base::{BaseRuntime, ControlEvent, ControlInput, ControlKind, DraftPhase};
use fret_core::behaviors::KeepLifecycle;
use fret_core::layout::{AvailableSpace, Size, ViewportMetrics};
use fret_core::paint::{PaintCache, PaintOverlay};
use fret_core::semantics::{SemanticActionRequest, SemanticsActions};
use fret_core::text::{ResolvedTextStyle, TextLayoutCache};
use fret_core::{
    ChangeSource, CursorIcon, CursorResolver, EventKind, FrameClockSample, InputEvent,
    InputResponse, NodeId, NodeKind, PointerId, SeatId, ShortcutPlatform, SurfaceOrigin,
    SurfaceWakeDemand, UiAction, UiCue, UiTree, WakeDemand,
};
use fret_data::frame::{
    PublishedAction, PublishedBatch, SurfaceFrame, SurfaceFrameInput, SurfaceFrameResult,
};
use fret_data::{BlueprintError, DataStore};
use fret_data::{patch::MountDelta, runtime::MountedBundle};
use fret_render::{Color, DrawList, UiSurface};
#[cfg(feature = "backend-wgpu")]
use fret_wgpu::FrameStats;
use thiserror::Error;
use winit::event_loop::{EventLoop, EventLoopProxy};
use winit::window::WindowId;

use self::driver::{Driver, ExitClose, MouseDrag, PaneClose};
#[cfg(feature = "backend-wgpu")]
use self::gpu::GpuOwnership;
#[cfg(feature = "devtools")]
use self::inspector::HostInspector;
use self::window::{NativeWindow, Windows, live_window};
use crate::a11y::{Accessibility, ActionResult, VirtualReveal};
use crate::driver_core::{DriverClockSample, EditLeases, HostSessionDriver, SurfaceClock};
use crate::{HostWindowId, SurfaceId, accessors, records};
use docking::DockContainer;
pub use fret_dockspace::{
    EdgeStripHit, FloatingTitleTarget, PlacementOptions, PointerClearance, ResolvedPlacement,
    SolvedContentSlots, SolvedEdgeStrip, SolvedHeader, SolvedSurface, TabStripConfigPatch,
    dockspace::{
        Axis, DockLayout, DockNode, DockSide, EdgeDockMode, EdgeInsets, ItemId, LayoutConfig,
        NodeId as DockNodeId,
    },
    dockspace_chrome::{HeaderActionId, HeaderActionSlot},
};

records! {
    /// Initial window properties and presentation policy for a native host.
    #[derive(Debug, Clone)]
    #[non_exhaustive]
    pub struct HostConfig {
        /// Initial native title.
        pub title: String,
        /// Initial logical client width.
        pub width: u32,
        /// Initial logical client height.
        pub height: u32,
        /// Optional initial outer position.
        pub position: Option<[i32; 2]>,
        /// Window clear in linear RGBA. Use `Color::TRANSPARENT` to clear to transparent.
        pub clear_color: Color,
        /// Minimum client size in native logical pixels.
        pub min_size: Option<[u32; 2]>,
        /// Maximum client size in native logical pixels.
        pub max_size: Option<[u32; 2]>,
        /// Allow interactive resizing.
        pub resizable: bool,
        /// Request native window decorations.
        pub decorations: bool,
        /// Integrate the titlebar on macOS or use a frameless client on other platforms.
        /// Configure the primary dock's drag region with [WindowChromeSlots::with_client_titlebar].
        pub client_titlebar: bool,
        /// Requests a transparent native window with WGPU. Software windows are opaque.
        pub transparent: bool,
        /// Selects the renderer for all windows. Used when starting the session.
        pub backend: HostBackend,
        /// WGPU presentation mode. Unsupported explicit modes fall back to automatic vsync.
        #[cfg(feature = "backend-wgpu")]
        pub present_mode: wgpu::PresentMode,
        /// Color output configuration for the display surface.
        #[cfg(feature = "backend-wgpu")]
        pub display_color: crate::surface::DisplayColor,
        /// `None` follows the system theme.
        pub theme: Option<winit::window::Theme>,
        /// Enables the F12 inspector shortcut with the `devtools` feature.
        pub visual_inspector: bool,
        /// Policy for resolving logical units to physical pixels.
        pub ui_scale_policy: fret_core::UiScalePolicy,
        /// Rounding applied to the resolved UI scale.
        pub ui_scale_snap: fret_core::UiScaleSnap,
        /// Disables 1px anti-aliasing fringes on rounded shapes, borders, lines, and clips.
        pub crisp_edges: bool,
        /// Default text raster policy for runs using `TextRenderMode::Auto`.
        pub text_render_mode: fret_render::TextRenderMode,
    }
}

impl HostConfig {
    /// Initialize a window with the supplied title and logical dimensions.
    pub fn new(title: impl Into<String>, width: u32, height: u32) -> Self {
        Self {
            title: title.into(),
            width: width.max(1),
            height: height.max(1),
            position: None,
            clear_color: Color::BLACK,
            min_size: None,
            max_size: None,
            resizable: true,
            decorations: true,
            client_titlebar: false,
            transparent: false,
            backend: HostBackend::default(),
            #[cfg(feature = "backend-wgpu")]
            present_mode: wgpu::PresentMode::AutoVsync,
            #[cfg(feature = "backend-wgpu")]
            display_color: Default::default(),
            theme: None,
            visual_inspector: false,
            ui_scale_policy: Default::default(),
            ui_scale_snap: Default::default(),
            crisp_edges: false,
            text_render_mode: fret_render::TextRenderMode::Auto,
        }
    }

    /// Configures a crisp integer-scaled virtual pixel-art canvas (letterboxed to fit the
    /// host window with whole-number pixel scaling, hard-edge shapes/clips, and pixel-crisp
    /// glyph sampling).
    #[must_use]
    pub fn with_pixel_canvas(mut self, logical_size: [u32; 2]) -> Self {
        let [w, h] = [logical_size[0].max(1), logical_size[1].max(1)];
        self.ui_scale_policy = fret_core::UiScalePolicy::ContainAspect {
            reference: [w as f32, h as f32],
        };
        self.ui_scale_snap = fret_core::UiScaleSnap::Integer;
        self.crisp_edges = true;
        self.text_render_mode = fret_render::TextRenderMode::PixelCrisp {
            base_ppem: 0,
            world_aa: false,
        };
        self
    }

    #[cfg(all(feature = "backend-wgpu", feature = "external-driver"))]
    pub(crate) fn apply_wgpu_prepare<'a>(
        &self,
        config: fret_wgpu::PrepareConfig<'a>,
    ) -> fret_wgpu::PrepareConfig<'a> {
        config
            .with_crisp_edges(self.crisp_edges)
            .with_text_render_mode(self.text_render_mode)
    }

    #[cfg(any(feature = "backend-cpu", feature = "external-driver"))]
    pub(crate) fn apply_cpu_renderer(&self, renderer: &mut fret_cpu::CpuUiRenderer) {
        renderer.set_crisp_edges(self.crisp_edges);
        renderer
            .glyph_cache_mut()
            .set_text_render_mode(self.text_render_mode);
    }
}

records! {
    impl Default for HostConfig {
        fn default() -> Self { Self::new("Fret", 1280, 720) }
    }
}

records! {
    /// Failure while starting or operating a host session.
    #[derive(Debug, Error)]
    #[non_exhaustive]
    pub enum HostError {
        /// External driver configuration or transport failed.
        #[cfg(feature = "external-driver")]
        #[error(transparent)]
        ExternalDriver(#[from] automation::ExternalDriverError),
        /// The native event loop failed.
        #[error(transparent)]
        EventLoop(#[from] winit::error::EventLoopError),
        /// A native window could not be created.
        #[error(transparent)]
        Window(#[from] winit::error::CreateWindowError),
        /// A required native window handle was unavailable.
        #[error(transparent)]
        WindowHandle(#[from] raw_window_handle::HandleError),
        /// A texture update failed.
        #[error(transparent)]
        TextureUpload(#[from] crate::TextureUploadError),
        /// The GPU backend reported an error.
        #[error("GPU: {0}")]
        Gpu(String),
        /// The GPU renderer failed to draw a frame.
        #[error(transparent)]
        #[cfg(feature = "backend-wgpu")]
        Render(#[from] fret_wgpu::RenderError),
        /// The software presenter failed.
        #[cfg(feature = "backend-cpu")]
        #[error(transparent)]
        Cpu(#[from] crate::CpuPresentError),
        /// Both GPU startup and CPU fallback failed.
        #[cfg(all(feature = "backend-cpu", feature = "backend-wgpu"))]
        #[error("GPU startup failed ({gpu}), and software fallback failed ({cpu})")]
        BackendStartup {
            /// Original GPU startup diagnostic.
            gpu: String,
            /// Failure from the software fallback.
            #[source]
            cpu: Box<HostError>,
        },
        /// Software rendering was requested but disabled at build time.
        #[error("the CPU backend requires the backend-cpu feature")]
        CpuBackendDisabled,
        /// GPU rendering was requested but disabled at build time.
        #[error("the GPU backend requires the backend-wgpu feature")]
        GpuBackendDisabled,
        /// Software presentation was requested with a shared GPU.
        #[error("a shared GPU requires the Auto or Wgpu backend")]
        CpuWithSharedGpu,
        /// No presentation backend is enabled.
        #[error("the selected rendering backend is unavailable")]
        BackendUnavailable,
        /// A UI blueprint could not be processed.
        #[error(transparent)]
        Blueprint(#[from] fret_data::BlueprintError),
        /// A mounted UI bundle reported an error.
        #[error(transparent)]
        Bundle(#[from] fret_data::runtime::BundleError),
        /// The visual inspector failed.
        #[cfg(feature = "devtools")]
        #[error(transparent)]
        Inspector(#[from] fret_devtools::DevToolsError),
        /// A vector layer operation failed.
        #[cfg(feature = "vello")]
        #[error(transparent)]
        Vello(#[from] fret_wgpu::VelloLayerError),
        /// The platform cannot present this popup.
        #[error("native popup positioning is unavailable for this owner and anchor")]
        PopupUnavailable,
        /// The surface already has an open popup.
        #[error("popup surface {0:?} is already open")]
        PopupAlreadyOpen(SurfaceId),
        /// No surface is registered with this ID.
        #[error("surface {0:?} is not registered and could not be restored")]
        MissingSurface(SurfaceId),
        /// The surface is already attached to a presentation.
        #[error("surface {0:?} already has a presentation")]
        SurfaceAlreadyPresented(SurfaceId),
        /// The requested window is unavailable.
        #[error("window {0:?} is unavailable")]
        WindowUnavailable(HostWindowId),
        /// The surface is currently unpresented.
        #[error("surface {0:?} has no window presentation")]
        SurfaceNotPresented(SurfaceId),
        /// The target window refused pointer capture.
        #[error("window {0:?} rejected the pointer lock request")]
        PointerLockRejected(HostWindowId),
        /// The session has started shutting down.
        #[error("the session is closing")]
        SessionClosing,
        /// The requested docking operation could not be completed.
        #[error("dock transaction was rejected")]
        Dock,
        /// The dock compositor received an invalid draw list.
        #[error("a dock pane produced an incompatible or invalid draw list")]
        InvalidDockDrawList,
        /// The docking engine rejected the operation.
        #[error(transparent)]
        DockEngine(#[from] dockspace::DockError),
    }
}

#[cfg(feature = "backend-wgpu")]
impl From<crate::surface::GpuError> for HostError {
    fn from(error: crate::surface::GpuError) -> Self {
        Self::Gpu(error.into_message())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImeKind {
    Builtin,
    Custom,
}

/// The focused editor and its native composition lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImeOwner {
    pub(crate) node: NodeId,
    pub(crate) epoch: u64,
    pub(crate) kind: ImeKind,
    pub(crate) target: fret_core::text::TextTargetStamp,
}
impl ImeOwner {
    pub(crate) fn custom(
        node: NodeId,
        epoch: u64,
        target: fret_core::text::TextTargetStamp,
    ) -> Self {
        Self {
            target,
            node,
            epoch,
            kind: ImeKind::Custom,
        }
    }
    /// Target and seat bound to this editor lifetime.
    pub fn target(self) -> fret_core::text::TextTargetStamp {
        self.target
    }
    /// Focusable editor node.
    pub fn node(self) -> NodeId {
        self.node
    }
    /// True for an application-provided text target.
    pub fn is_custom(self) -> bool {
        self.kind == ImeKind::Custom
    }
}

/// One public native text window and its settlement state.
#[derive(Debug, Clone, PartialEq)]
pub struct ImePublication {
    pub(crate) owner: ImeOwner,
    pub(crate) projection: fret_core::text::PublicTextInputProjection,
    pub(crate) pending: bool,
    #[cfg(target_os = "macos")]
    pub(crate) geometry: Vec<window::ImeSegment>,
}
impl ImePublication {
    pub(crate) fn new(
        owner: ImeOwner,
        projection: fret_core::text::PublicTextInputProjection,
    ) -> Self {
        debug_assert_eq!(owner.target, projection.stamp().target);
        Self {
            owner,
            projection,
            pending: false,
            #[cfg(target_os = "macos")]
            geometry: Vec::new(),
        }
    }
    /// Editor that supplied this window.
    pub fn owner(&self) -> ImeOwner {
        self.owner
    }
    /// Validated excerpt in absolute document coordinates.
    pub fn projection(&self) -> &fret_core::text::PublicTextInputProjection {
        &self.projection
    }
    /// Focusable host node.
    pub fn node(&self) -> NodeId {
        self.owner.node
    }
    /// Full credentials including current geometry.
    pub fn input_stamp(&self) -> fret_core::TextInputStamp {
        self.projection.stamp()
    }
    /// Committed source revision.
    pub fn doc_revision(&self) -> u64 {
        self.input_stamp().content.doc_rev
    }
    /// Native composition epoch.
    pub fn ime_epoch(&self) -> u64 {
        self.owner.epoch
    }
    /// Includes the interval between an empty preedit and its commit.
    pub fn is_composing(&self) -> bool {
        self.projection.composition_state() != fret_core::text::TextCompositionState::Idle
    }
    /// Caret in surface coordinates.
    pub fn cursor_area(&self) -> fret_render::Rect {
        self.projection.caret_rect()
    }
    /// Candidate area for marked text.
    pub fn composition_area(&self) -> Option<fret_render::Rect> {
        self.projection.composition_rect()
    }
    /// Whether the candidate is clipped.
    pub fn is_clipped(&self) -> bool {
        self.projection.clipped()
    }
    /// Public UTF-8 window.
    pub fn surrounding_text(&self) -> &str {
        self.projection.text()
    }
    /// Local anchor byte.
    pub fn surrounding_anchor_utf8(&self) -> usize {
        self.projection.local_selection_bytes()[0]
    }
    /// Local focus byte.
    pub fn surrounding_cursor_utf8(&self) -> usize {
        self.projection.local_selection_bytes()[1]
    }
    /// Directed local UTF-16 endpoints.
    pub fn surrounding_selection_utf16(&self) -> [usize; 2] {
        self.projection.local_selection_utf16()
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn marked_utf16(&self) -> Option<std::ops::Range<usize>> {
        self.projection.local_marked_utf16().map(|r| r.start..r.end)
    }
}

#[derive(Debug)]
struct PendingDiscard {
    node: NodeId,
    expected: fret_core::TextInputStamp,
    epoch: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StoreSyncMark {
    id: fret_data::store::StoreId,
    value_revision: u64,
    keyed_table_epoch: u64,
}

impl StoreSyncMark {
    fn capture(store: &DataStore) -> Self {
        Self {
            id: store.id(),
            value_revision: store.value_revision(),
            keyed_table_epoch: store.keyed_table_epoch(),
        }
    }
}

records! {
    /// Logical surface state survives a window move. GPU pass state belongs to the native window.
    #[derive(Debug)]
    pub struct HostedSurface {
        /// Retained UI nodes for this surface.
        pub tree: UiTree,
        /// Data backing the surface's bindings.
        pub store: DataStore,
        /// Control runtime for the retained tree.
        pub controls: BaseRuntime,
        /// Root node dispatched and presented by the host.
        pub root: NodeId,
        /// Statistics from the GPU frame.
        #[cfg(feature = "backend-wgpu")]
        pub frame_stats: FrameStats,
        paint_cache: PaintCache, list: DrawList,
        pane: scheduling::PaneState,
        focused: Option<NodeId>, tree_id: TreeId,
        #[cfg(feature = "devtools")]
        inspector: HostInspector,
        active_touches: Vec<PointerId>,
        accessibility_scroll: window::AccessibilityScroll,
        clock: SurfaceClock,
        #[cfg(feature = "external-driver")]
        driver_time: Option<automation::DriverTime>,
        pending_environment: Option<environment::NativeSurfaceEnvironment>,
        synced_store: Option<StoreSyncMark>,
        layout_scroll_revision: u64,
        window_environment: Option<environment::AppliedWindowEnvironment>,
        completed_frame_epoch: u64,
        published_actions: Vec<PublishedAction>,
        delivered_edits: EditLeases,
        live_mount: Option<crate::LiveMount>,
        event_proxy: Option<(HostEventProxy, SurfaceId)>,
        shared_store: Option<fret_data::SharedReadStore>,
        native_preedit: Option<window::NativePreedit>,
        custom_ime: Option<ImePublication>,
        pub(crate) input_batch: Option<crate::text_surface::InputBatch>,
        custom_ime_discard: Option<PendingDiscard>,
    }
}

fn profile_sink(
    slot: &mut Option<Box<dyn fret_render::ProfilerSink>>,
) -> Option<&mut dyn fret_render::ProfilerSink> {
    slot.as_mut()
        .map(|sink| &mut **sink as &mut dyn fret_render::ProfilerSink)
}

type SurfacePaintIdentity = (SurfaceId, fret_core::TreeId, NodeId);

impl HostedSurface {
    /// Take ownership in `HostApp::on_surface_destroyed`. The session disposes of
    /// the empty replacement while the original tree, mounts and store stay together.
    /// Replaces this surface's tree, store, controls, and root in place without resetting the
    /// host-owned clock origin, virtual driver clock, wake callbacks, or lifecycle state.
    pub fn install_content(
        &mut self,
        mut tree: UiTree,
        mut store: DataStore,
        controls: BaseRuntime,
        root: NodeId,
    ) {
        tree.set_default_shortcut_platform(ShortcutPlatform::from_os(std::env::consts::OS));
        if let Some(shared) = &self.shared_store {
            store.set_fallback(Some(shared));
        }
        if let Some((proxy, id)) = &self.event_proxy {
            proxy.wake_on_publication(&mut store, *id);
        }
        self.tree = tree;
        self.store = store;
        self.controls = controls;
        self.root = root;
        #[cfg(feature = "devtools")]
        {
            self.inspector = HostInspector::default();
        }
        self.paint_cache = PaintCache::new();
        self.focused = None;
        self.active_touches.clear();
        self.accessibility_scroll = Default::default();
        self.pending_environment = None;
        self.synced_store = None;
        self.layout_scroll_revision = 0;
        self.window_environment = None;
        self.published_actions.clear();
        self.delivered_edits = EditLeases::default();
        self.live_mount = None;
        self.native_preedit = None;
        self.custom_ime = None;
        self.custom_ime_discard = None;
        self.pane = Default::default();
        self.pane.redraw();
        self.tree.mark_surface_reveal_snap(self.root);
    }

    /// Consumes this surface and returns its retained tree, store, controls, and root.
    pub fn into_parts(self) -> (UiTree, DataStore, BaseRuntime, NodeId) {
        (self.tree, self.store, self.controls, self.root)
    }

    /// Returns the AccessKit [`accesskit::TreeId`] bound to this hosted surface.
    #[inline]
    #[must_use]
    pub const fn accessibility_tree_id(&self) -> accesskit::TreeId {
        self.tree_id
    }

    pub(crate) fn discard_requested(
        &mut self,
        node: NodeId,
        target: fret_core::text::TextTargetStamp,
        epoch: u64,
    ) -> Option<fret_core::TextInputStamp> {
        let discard = self
            .custom_ime_discard
            .as_ref()
            .filter(|d| d.node == node)?;
        if discard.expected.target == target && discard.epoch == epoch {
            return Some(discard.expected);
        }
        self.custom_ime_discard = None;
        None
    }

    pub(crate) fn finish_custom_ime_discard(&mut self, node: NodeId) {
        self.custom_ime_discard.take_if(|d| d.node == node);
    }

    pub(crate) fn withdraw_custom_ime(&mut self, node: NodeId) {
        self.custom_ime.take_if(|s| s.node() == node);
    }

    /// Drop the published native window when its host is detached.
    pub fn clear_custom_ime(&mut self) {
        self.custom_ime = None;
    }

    /// Publishes or clears the active custom text surface's native IME snapshot.
    pub(crate) fn set_custom_ime(&mut self, snapshot: Option<ImePublication>) {
        if snapshot.as_ref().is_some_and(ImePublication::is_composing) {
            self.tree.cancel_gamepad_hold(fret_core::SeatId::PRIMARY);
        }
        self.custom_ime = snapshot;
    }

    /// Borrows the current custom text surface IME snapshot, if any.
    #[inline]
    #[must_use]
    pub fn custom_ime(&self) -> Option<&ImePublication> {
        self.custom_ime.as_ref().filter(|s| {
            self.tree
                .text_capabilities(self.root, fret_core::SeatId::PRIMARY, s.node())
                .can_edit_public()
        })
    }

    /// Revoke only this leaf. Return the last mutation credentials even if the live
    /// policy already suppresses the public snapshot.
    pub(crate) fn revoke_custom_ime(
        &mut self,
        node: NodeId,
        epoch: u64,
    ) -> Option<fret_core::TextInputStamp> {
        self.custom_ime_discard.take_if(|d| d.node == node);
        let old = self.custom_ime.take_if(|s| s.node() == node)?;
        (old.ime_epoch() == epoch).then(|| old.input_stamp())
    }

    pub(crate) fn request_custom_ime_discard(&mut self, node: NodeId) {
        if let Some(snapshot) = self.custom_ime.take_if(|s| s.node() == node) {
            self.custom_ime_discard = Some(PendingDiscard {
                node,
                expected: snapshot.input_stamp(),
                epoch: snapshot.ime_epoch(),
            });
        }
    }

    /// Move out the retiring surface and leave a minimal empty tree in its place.
    pub fn take_on_destroy(&mut self) -> Box<Self> {
        let mut tree = fret_core::UiTree::new();
        let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
        Box::new(std::mem::replace(
            self,
            Self::new(tree, Default::default(), Default::default(), root),
        ))
    }

    accessors! {
        /// Combine a retained tree, bindings and controls into a hosted surface.
        pub fn new(mut tree: UiTree, store: DataStore, controls: BaseRuntime, root: NodeId) -> Self = {
            tree.set_default_shortcut_platform(ShortcutPlatform::from_os(std::env::consts::OS));
            Self {
                tree, store, controls, root,
                #[cfg(feature = "backend-wgpu")]
                frame_stats: FrameStats::default(),
                paint_cache: PaintCache::new(),
                pane: Default::default(),
                list: {
                    let mut list = DrawList::with_capacity(256, 1024);
                    list.set_debug_labels_enabled(
                        std::env::var_os("FRET_GPU_DEBUG_LABELS").is_some_and(|value| value == "1"),
                    );
                    list
                },
                focused: None, tree_id: TreeId(uuid::Uuid::new_v4()),
                #[cfg(feature = "devtools")]
                inspector: HostInspector::default(),
                active_touches: Vec::new(),
                accessibility_scroll: Default::default(),
                clock: SurfaceClock::new(Instant::now()),
                #[cfg(feature = "external-driver")]
                driver_time: None,
                pending_environment: None,
                synced_store: None,
                layout_scroll_revision: 0,
                window_environment: None,
                completed_frame_epoch: 0,
                published_actions: Vec::new(),
                delivered_edits: EditLeases::default(),
                live_mount: None,
                event_proxy: None,
                shared_store: None,
                native_preedit: None,
                custom_ime: None,
                input_batch: None,
                custom_ime_discard: None,
            }
        };
        /// Routes a native request through the published tree, host, and built-in controls.
        #[must_use]
        pub fn accessibility_action(&mut self, surface: SurfaceId, app: &mut impl HostApp,
            bridge: &Accessibility, request: accesskit::ActionRequest) -> bool = {
            self.accessibility_action_at(surface, app, bridge, request, Instant::now())
        };
    }

    pub(super) fn accessibility_action_at(
        &mut self,
        surface: SurfaceId,
        app: &mut impl HostApp,
        bridge: &Accessibility,
        request: accesskit::ActionRequest,
        now: Instant,
    ) -> bool {
        self.pane.input();
        self.sample_control_clock(now);
        let set_value = request.action == accesskit::Action::SetValue;
        let editor = matches!(
            (request.action, request.data.as_ref()),
            (
                accesskit::Action::SetValue | accesskit::Action::ReplaceSelectedText,
                Some(accesskit::ActionData::Value(_)),
            )
        )
        .then(|| bridge.published_node(request.target_tree, request.target_node))
        .flatten()
        .and_then(|node| Some((node, self.tree.text_edit(node)?.content_revision())));
        let notify = |ui: &mut Self, target| {
            if let Some((node, revision)) = editor.filter(|&(node, _)| node == target) {
                // SetValue also commits a draft whose bytes already match the requested value.
                ui.notify_text_change(
                    node,
                    (!set_value).then_some(revision),
                    ChangeSource::Programmatic,
                );
            }
        };
        match bridge.action(&mut self.tree, request) {
            ActionResult::CustomText(node, action) => {
                app.custom_text_action(surface, self, node, action)
            }
            ActionResult::RevealText(node) => app.reveal_custom_text(surface, self, node),
            ActionResult::Ignored => false,
            ActionResult::Handled => {
                if let Some((target, _)) = editor {
                    notify(self, target);
                }
                true
            }
            ActionResult::TextEdited(target) => {
                notify(self, target);
                true
            }
            ActionResult::Widget(request) => {
                if request.action() == SemanticsActions::EDIT_TEXT {
                    notify(self, request.target());
                }
                app.handle_semantic_action(surface, self, request)
                    || self.run_semantic_action(request)
            }
            ActionResult::RevealVirtual(reveal) => bridge
                .virtual_reveal_key(&self.tree, reveal)
                .is_some_and(|key| app.reveal_virtual_item(surface, self, reveal, key)),
            _ => false,
        }
    }

    fn notify_text_change(&mut self, editor: NodeId, revision: Option<u64>, source: ChangeSource) {
        if self
            .tree
            .text_edit(editor)
            .is_some_and(|edit| revision.is_none_or(|revision| edit.content_revision() != revision))
        {
            self.controls.notify_text_edited(
                &mut self.tree,
                &mut self.store,
                self.root,
                editor,
                source,
            );
        }
    }

    fn run_semantic_action(&mut self, mut request: SemanticActionRequest) -> bool {
        let target = request.target();
        let action = request.action();
        if request.semantics_id() != self.tree.semantics_id(target)
            || !self.tree.semantic_action_allowed(self.root, target, action)
        {
            return false;
        }
        #[cfg(feature = "devtools")]
        if self.inspector.is_open() {
            match self.inspector.route_semantic(
                &mut self.tree,
                &mut self.store,
                SeatId::PRIMARY,
                request,
            ) {
                Ok(true) => return true,
                Ok(false) => {}
                Err(_) => return false,
            }
        }
        let part_owner = self.controls.part_owner(target);
        let control = part_owner
            .map(|owner| owner.control())
            .or_else(|| self.controls.control(target));
        let kind = control
            .and_then(|id| self.controls.state(id))
            .map(|state| state.spec().kind);
        if matches!(
            kind,
            Some(
                ControlKind::ScrollBar
                    | ControlKind::ScrollArea
                    | ControlKind::DragNumber
                    | ControlKind::Slider
                    | ControlKind::Rating
            )
        ) && matches!(
            action,
            SemanticsActions::INCREMENT | SemanticsActions::DECREMENT
        ) {
            // Relative actions use current control state. SetValue retains its explicit operand.
            request = request.with_numeric(None);
        }
        let dispatch = |ui: &mut Self| {
            ui.tree.with_input_origin(ui.root, SeatId::PRIMARY, |tree| {
                ui.controls.dispatch_semantic_detailed(
                    tree,
                    &mut ui.store,
                    ui.root,
                    SeatId::PRIMARY,
                    request,
                )
            })
        };
        let handled = match action {
            SemanticsActions::ACTIVATE => {
                let result = dispatch(self);
                let triggered =
                    !result.consumed_activate && self.tree.activate_semantic(self.root, target);
                result.handled || triggered
            }
            SemanticsActions::EXPAND | SemanticsActions::COLLAPSE => {
                let event = if action == SemanticsActions::EXPAND {
                    EventKind::Expand
                } else {
                    EventKind::Collapse
                };
                self.tree
                    .trigger(target, &event, ChangeSource::Programmatic)
                    || dispatch(self).handled
            }
            _ if control.is_none() => request.numeric().is_some_and(|value| {
                self.tree.edit_semantic_value(
                    self.root,
                    target,
                    action,
                    fret_core::UiValue::F64(value),
                )
            }),
            _ => dispatch(self).handled,
        };
        #[cfg(feature = "devtools")]
        self.inspector_semantic_route(target, handled);
        handled
    }

    /// Returns the origin stored in actions issued by this logical surface.
    pub fn surface_origin(&self) -> SurfaceOrigin {
        self.tree.surface_origin(self.root)
    }

    /// Metadata for an item borrowed from the current native batch during `on_actions`.
    /// An equal action copied or queued elsewhere does not identify the batch item.
    pub fn published_action(&self, action: &UiAction) -> Option<&PublishedAction> {
        self.published_actions
            .iter()
            .find(|item| std::ptr::eq(&item.action, action))
    }

    /// The current native batch, available during `HostApp::on_actions`.
    pub fn published_actions(&self) -> &[PublishedAction] {
        &self.published_actions
    }

    /// Claims the remaining actions from the current native publication during `on_actions`.
    /// Actions queued by the callback remain pending for the next publication.
    pub fn take_published_actions(&mut self) -> Vec<PublishedAction> {
        std::mem::take(&mut self.published_actions)
    }

    fn request_publication_after(&mut self, revision: u64) {
        if self.store.value_revision() != revision || self.store.has_pending_publication(&self.tree)
        {
            self.tree.request_anim_frame(self.root);
        }
    }

    fn sample_control_clock(&mut self, now: Instant) {
        let nanos = self.control_clock_ns(now);
        self.tree.sample_frame_time(nanos);
        self.controls.sample_timer_time(&self.tree, nanos);
    }

    fn virtual_clock_active(&self) -> bool {
        #[cfg(feature = "external-driver")]
        return self
            .driver_time
            .as_ref()
            .is_some_and(automation::DriverTime::active);
        #[cfg(not(feature = "external-driver"))]
        false
    }

    fn clock_sample(&self, now: Instant) -> Instant {
        #[cfg(feature = "external-driver")]
        if let Some(driver) = &self.driver_time {
            return driver.sample(now);
        }
        now
    }

    fn clock_deadline(&self, elapsed: std::time::Duration) -> Option<Instant> {
        #[cfg(feature = "external-driver")]
        if self.virtual_clock_active() {
            return None;
        }
        let at = self.clock.instant_at(elapsed)?;
        #[cfg(feature = "external-driver")]
        if let Some(driver) = &self.driver_time {
            return driver.deadline(at);
        }
        Some(at)
    }

    fn control_clock_ns(&self, now: Instant) -> u64 {
        self.clock.nanoseconds(self.clock_sample(now))
    }

    fn next_native_frame_epoch(&self) -> u64 {
        self.tree.active_frame_epoch().unwrap_or_else(|| {
            self.completed_frame_epoch
                .max(self.controls.frame_counter())
                .saturating_add(1)
        })
    }

    fn join_frame_epoch(&mut self, epoch: Option<u64>) -> u64 {
        let epoch = self
            .tree
            .active_frame_epoch()
            .or(epoch)
            .unwrap_or_else(|| self.next_native_frame_epoch());
        self.tree.set_active_frame_epoch(Some(epoch));
        epoch
    }

    fn close_frame_epoch(&mut self) {
        if let Some(epoch) = self.tree.active_frame_epoch() {
            self.completed_frame_epoch = self.completed_frame_epoch.max(epoch);
            self.tree.set_active_frame_epoch(None);
        }
    }

    fn with_redraw_epoch<R>(&mut self, redraw: impl FnOnce(&mut Self) -> R) -> R {
        self.tree.begin_style_reconciliation();
        let result = redraw(self);
        self.tree.end_frame_style_reconciliation(self.root);
        self.close_frame_epoch();
        result
    }

    fn native_frame_clock(&self, dt_seconds: f32, now: Instant) -> FrameClockSample {
        let sample = self.clock_sample(now);
        let dt_seconds = if self.virtual_clock_active() && sample != now {
            0.0
        } else {
            dt_seconds
        };
        self.clock.frame(
            DriverClockSample {
                real: sample,
                sim_delta: std::time::Duration::try_from_secs_f32(dt_seconds).unwrap_or_default(),
            },
            self.next_native_frame_epoch(),
        )
    }

    fn advance_shortcut_clock(&mut self, now: Instant) -> bool {
        let now = self.clock_sample(now);
        self.tree.advance_keymap_clock(self.clock.elapsed(now))
    }

    fn shortcut_deadline(&self) -> Option<Instant> {
        self.clock_deadline(self.tree.key_chord_deadline()?)
    }

    /// Samples redraw work using the same monotonic nanosecond domain as the frame clock.
    pub fn wake_demand(&self, monotonic_ns: u64) -> SurfaceWakeDemand {
        HostSessionDriver::wake_demand(&self.tree, &self.controls, self.root, monotonic_ns)
    }

    fn instant_at_deadline(&self, demand: WakeDemand) -> Option<Instant> {
        self.clock_deadline(std::time::Duration::from_nanos(demand.deadline_ns()?))
    }

    fn control_timer_deadline(&self, now: Instant) -> Option<Instant> {
        self.instant_at_deadline(
            self.controls
                .surface_timer_wake_demand(&self.tree, self.root, self.control_clock_ns(now))
                .demand(),
        )
    }

    /// Returns the next one-shot wake in the native clock domain.
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let wake = self.wake_demand(self.control_clock_ns(now));
        self.instant_at_deadline(wake.demand())
            .into_iter()
            .chain(self.shortcut_deadline())
            .min()
    }

    /// Resolves layout with caller-provided fonts and the default intrinsic sizes.
    pub fn layout(
        &mut self,
        surface: UiSurface,
        text: &mut TextLayoutCache,
    ) -> Result<(), HostError> {
        let input = frame_input(self.root, surface, 0.0);
        self.control_frame(text)
            .layout_for_input(input, SurfaceFrameInput::layout)?;
        Ok(())
    }

    /// Resolves layout with the application's intrinsic measurement hook.
    pub fn layout_with_app(
        &mut self,
        surface: SurfaceId,
        mut input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
        app: &mut impl HostApp,
    ) -> Result<(), HostError> {
        input.root = self.root;
        let mut context = AppLayout {
            app,
            surface,
            #[cfg(feature = "devtools")]
            root: self.root,
            live_mount: self.live_mount.as_mut(),
            #[cfg(feature = "devtools")]
            inspector: &mut self.inspector,
        };
        UiSurfaceRuntime::new(
            SurfaceFrame::new(
                &mut self.tree,
                &mut self.store,
                text,
                &mut self.paint_cache,
                &mut self.list,
            ),
            &mut self.controls,
        )
        .layout_for_input_with_feedback(
            input,
            &mut context,
            AppLayout::solve,
            AppLayout::feedback,
        )?;
        self.layout_scroll_revision = self.tree.scroll_revision();
        Ok(())
    }

    /// Enable coarse source annotations on subsequent GPU captures.
    pub fn set_capture_debug_labels(&mut self, enabled: bool) {
        self.list.set_debug_labels_enabled(enabled);
    }

    /// Borrow the surface's retained draw commands.
    pub fn draw_list(&self) -> &DrawList {
        &self.list
    }

    fn paint_identity(&self, surface: SurfaceId) -> SurfacePaintIdentity {
        (surface, self.tree.id(), self.root)
    }

    /// Resolves mounts and shares their drained deltas with built-in and external controllers.
    ///
    /// Enable [`fret_data::patch::MountOptions::track_changes`] to record changes.
    /// The runtime retires mounts whose roots have already been removed.
    /// Explicitly unmounting a blueprint returns its final delta from [`MountedBundle::unmount`].
    /// Dispatch that delta to the external controllers at the point of unmount.
    pub fn flush_with_mount_deltas<'mount>(
        &mut self,
        text: &mut TextLayoutCache,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBundle, &MountDelta),
    ) -> Result<(), HostError> {
        self.control_frame(text)
            .flush_with_mount_deltas(mounts, receive)?;
        Ok(())
    }

    /// Publishes mounted changes and returns the ordered actions ready for host settlement.
    pub fn publish_with_mount_deltas<'mount>(
        &mut self,
        text: &mut TextLayoutCache,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBundle, &MountDelta),
    ) -> Result<PublishedBatch, HostError> {
        Ok(self.control_frame(text).publish(mounts, receive)?)
    }

    #[doc(hidden)]
    pub fn publish_with_controller_mount<'mount>(
        &mut self,
        text: &mut TextLayoutCache,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
        controller_mount: (&'mount mut MountedBundle, &mut BaseRuntime),
    ) -> Result<PublishedBatch, HostError> {
        Ok(self
            .control_frame(text)
            .publish_with_controller_mount(mounts, controller_mount)?)
    }

    /// Publishes and delivers queued input through the same callbacks as the native driver.
    pub fn settle_input_with_app(
        &mut self,
        app: &mut impl HostApp,
        clipboard: &mut ClipboardService,
        window_and_surface: (HostWindowId, SurfaceId),
        event: Option<&InputEvent>,
        response: &mut InputResponse,
        text: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        driver::drain_actions(
            app,
            clipboard,
            window_and_surface,
            self,
            event,
            response,
            text,
        )
    }

    /// Runs the same retained frame step as the window driver.
    pub fn step<'mount>(
        &mut self,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
    ) -> Result<SurfaceFrameResult, HostError> {
        self.step_manually(input, text, |runtime, input| runtime.step(input, mounts))
    }

    /// Presents using the monotonic clock sample shared by this tree's presenting roots.
    pub fn step_with_clock<'mount>(
        &mut self,
        input: SurfaceFrameInput,
        clock: FrameClockSample,
        text: &mut TextLayoutCache,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
    ) -> Result<SurfaceFrameResult, HostError> {
        self.step(input.with_clock(clock), text, mounts)
    }

    /// Runs the embedded frame with Base controls and application overlays in paint order.
    pub fn step_with_overlay<'mount>(
        &mut self,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
        overlay: &mut dyn PaintOverlay,
    ) -> Result<SurfaceFrameResult, HostError> {
        self.step_manually(input, text, |runtime, input| {
            runtime.step_with_overlay(input, mounts, overlay)
        })
    }

    /// Dispatches mount deltas before layout and paint in an embedded frame.
    pub fn step_with_mount_deltas<'mount>(
        &mut self,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBundle, &MountDelta),
    ) -> Result<SurfaceFrameResult, HostError> {
        self.step_manually(input, text, |runtime, input| {
            runtime.step_with_mount_deltas(input, mounts, receive)
        })
    }

    /// Dispatches mount deltas before layout and paints the application overlay in retained order.
    pub fn step_with_overlay_and_mount_deltas<'mount>(
        &mut self,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
        overlay: &mut dyn PaintOverlay,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBundle, &MountDelta),
    ) -> Result<SurfaceFrameResult, HostError> {
        self.step_manually(input, text, |runtime, input| {
            runtime.step_with_overlay_and_mount_deltas(input, mounts, overlay, receive)
        })
    }

    fn step_manually(
        &mut self,
        mut input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
        step: impl FnOnce(
            UiSurfaceRuntime<'_>,
            SurfaceFrameInput,
        ) -> Result<SurfaceFrameResult, fret_data::BlueprintError>,
    ) -> Result<SurfaceFrameResult, HostError> {
        #[cfg(feature = "devtools")]
        self.abandon_untraced_frame();
        input.root = self.root;
        Ok(self.with_redraw_epoch(|ui| {
            let epoch = ui.join_frame_epoch(input.frame_epoch());
            step(ui.control_frame(text), input.with_frame_epoch(epoch))
        })?)
    }

    #[cfg(feature = "devtools")]
    fn abandon_untraced_frame(&mut self) {
        self.inspector.abandon_frame();
        self.inspector.clear_batches(&mut self.tree, self.root);
    }

    /// Resolves the application's mounts, advances time, and extracts paint with its measurements.
    pub fn step_with_app(
        &mut self,
        surface: SurfaceId,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
        app: &mut impl HostApp,
    ) -> Result<SurfaceFrameResult, HostError> {
        self.step_with_app_at(surface, input, Instant::now(), text, app)
    }

    /// Runs a surface frame with a caller-sampled native monotonic time.
    /// `input.delta_seconds` drives motion unless the input requests wall-clock motion.
    pub fn step_with_app_at(
        &mut self,
        surface: SurfaceId,
        mut input: SurfaceFrameInput,
        now: Instant,
        text: &mut TextLayoutCache,
        app: &mut impl HostApp,
    ) -> Result<SurfaceFrameResult, HostError> {
        app.prepare_surface(surface, self);
        input.root = self.root;
        let result = self.with_redraw_epoch(|ui| {
            let epoch = ui.join_frame_epoch(input.frame_epoch());
            let clock = ui.native_frame_clock(input.delta_seconds, now);
            input = input.with_clock(clock);
            #[cfg(feature = "devtools")]
            let bindings_started = {
                ui.inspector.clear_batches(&mut ui.tree, ui.root);
                ui.inspector.begin_frame()
            };
            ui.tree
                .flush_diagnostics(epoch, fret_core::FrameStage::InputArbitration);
            ui.flush_app_mounts(surface, Some(input), epoch, text, app, true)
                .and_then(|(_, error)| error.map_or(Ok(()), Err))?;
            #[cfg(feature = "devtools")]
            ui.inspector.bindings_finished(bindings_started);
            ui.finish_app_frame(surface, input, clock, text, app, None)
        });
        #[cfg(feature = "devtools")]
        if result.is_ok() {
            self.inspector.complete_frame(None);
        } else {
            self.inspector.abandon_frame();
        }
        result
    }

    fn finish_app_frame(
        &mut self,
        surface: SurfaceId,
        mut input: SurfaceFrameInput,
        clock: FrameClockSample,
        text: &mut TextLayoutCache,
        app: &mut impl HostApp,
        profiler: Option<&mut dyn fret_render::ProfilerSink>,
    ) -> Result<SurfaceFrameResult, HostError> {
        input.root = self.root;
        input = input.with_clock(clock);
        #[cfg(feature = "devtools")]
        {
            self.inspector.detach_if_foreign(
                &mut self.tree,
                &mut self.store,
                self.root,
                app,
                surface,
                self.live_mount.as_mut(),
            );
            self.inspector.present(&mut self.tree, self.root)?;
        }
        let context = AppLayout {
            app,
            surface,
            #[cfg(feature = "devtools")]
            root: self.root,
            live_mount: self.live_mount.as_mut(),
            #[cfg(feature = "devtools")]
            inspector: &mut self.inspector,
        };
        #[cfg(feature = "devtools")]
        let layout_started = context.inspector.measure();
        #[cfg(feature = "devtools")]
        let mut paint_started = None;
        let runtime = UiSurfaceRuntime::new(
            SurfaceFrame::new(
                &mut self.tree,
                &mut self.store,
                text,
                &mut self.paint_cache,
                &mut self.list,
            ),
            &mut self.controls,
        )
        .with_clock(clock);
        let mut phase = fret_render::ProfileGuard::new(profiler, fret_render::ProfileSpan::Layout);
        let mut before_paint = |frame: &mut SurfaceFrame<'_>| {
            if phase.sink().is_none() {
                return;
            }
            // Mirror SurfaceFrame::try_finish_with_layout at its pre-paint boundary.
            // Settle late invalidations before deciding whether this frame reuses the list.
            let needs_extract = |frame: &SurfaceFrame<'_>| {
                input.force_extract
                    || frame.tree().has_dirty_surface_visuals(input.root)
                    || frame.draw_list().font_scope() != frame.text().font_scope()
            };
            if !needs_extract(frame) {
                if frame.store().material_registry().revision() != 0 {
                    frame.tree_mut().invalidate_revoked_material_paint();
                }
                frame.tree_mut().reconcile_active_pointer_hover();
            }
            if needs_extract(frame) {
                phase.transition(fret_render::ProfileSpan::Extract);
            }
        };
        let result = runtime.finish_with_scoped_overlays(
            input,
            context,
            AppLayout::solve,
            AppLayout::feedback,
            |context, _frame| -> Result<_, HostError> {
                #[cfg(feature = "devtools")]
                {
                    let AppLayout {
                        app,
                        inspector,
                        root,
                        live_mount,
                        ..
                    } = context;
                    if inspector.is_open() {
                        let mut live_mount = live_mount;
                        inspector.sync(_frame, root, app, surface, live_mount.as_deref_mut())?;
                        // New inspector rows or a replaced skin can dirty the panel's own geometry.
                        if _frame.needs_layout(input) {
                            let (tree, text) = _frame.tree_text_mut();
                            tree.with_deferred_pointer_hover(|tree| {
                                input.layout_with_measure(tree, text, app_measure(app, surface));
                            });
                            if inspector.has_pending_reveal() {
                                inspector.sync(_frame, root, app, surface, live_mount)?;
                                if _frame.needs_layout(input) {
                                    let (tree, text) = _frame.tree_text_mut();
                                    tree.with_deferred_pointer_hover(|tree| {
                                        input.layout_with_measure(
                                            tree,
                                            text,
                                            app_measure(app, surface),
                                        );
                                    });
                                }
                            }
                        }
                        {
                            let (tree, store) = _frame.tree_store_mut();
                            inspector.prepare_perf_plot(tree, store);
                        }
                        paint_started = layout_started.map(|_| Instant::now());
                        before_paint(_frame);
                        return Ok((
                            app,
                            Some((root, &inspector.marks[..], inspector.perf_plot_overlay())),
                        ));
                    }
                    let (tree, store) = _frame.tree_store_mut();
                    inspector.flush_pending_bundle_release(
                        tree, store, root, app, surface, live_mount,
                    )?;
                    before_paint(_frame);
                    Ok((app, None))
                }
                #[cfg(not(feature = "devtools"))]
                {
                    before_paint(_frame);
                    Ok((context.app, ()))
                }
            },
            |(app, _inspector), paint| {
                let mut extract = |overlay: Option<&mut dyn PaintOverlay>| {
                    #[cfg(feature = "devtools")]
                    if let Some((root, marks, perf_plot)) = _inspector {
                        let mut overlay = overlay;
                        let mut diagnostic = devtools_skin::DiagnosticOverlay::new(
                            root,
                            marks,
                            overlay.as_mut().map(|o| &mut **o as &mut dyn PaintOverlay),
                        );
                        if let Some((plot, list)) = perf_plot {
                            diagnostic = diagnostic.with_perf_plot(plot, list);
                        }
                        return paint(Some(&mut diagnostic));
                    }
                    paint(overlay)
                };
                // End the borrow of the registration table before borrowing the legacy painter.
                {
                    let mut app_mux = crate::PaintOverlayMux::new();
                    app.paint_overlays(surface, &mut app_mux);
                    if !app_mux.is_empty() {
                        return extract(Some(&mut app_mux));
                    }
                }
                extract(app.paint_overlay(surface))
            },
        )?;
        drop(phase);
        self.layout_scroll_revision = self.tree.scroll_revision();
        #[cfg(feature = "devtools")]
        if let Some((layout, paint)) = layout_started.zip(paint_started) {
            self.inspector.record_paint(
                paint.saturating_duration_since(layout),
                paint.elapsed(),
                result.repainted().then(|| self.paint_cache.last_stats()),
            );
        }
        Ok(result)
    }

    fn cursor_with_app(&self, surface: SurfaceId, app: &impl HostApp) -> CursorIcon {
        self.tree
            .cursor_icon_with(PointerId::Mouse, app.cursor_resolver(surface))
    }

    fn control_frame<'a>(&'a mut self, text: &'a mut TextLayoutCache) -> UiSurfaceRuntime<'a> {
        self.control_frame_with_mount(text).0
    }

    fn control_frame_with_mount<'a>(
        &'a mut self,
        text: &'a mut TextLayoutCache,
    ) -> (UiSurfaceRuntime<'a>, Option<&'a mut crate::LiveMount>) {
        let epoch = self.tree.active_frame_epoch();
        let mut runtime = UiSurfaceRuntime::new(
            SurfaceFrame::new(
                &mut self.tree,
                &mut self.store,
                text,
                &mut self.paint_cache,
                &mut self.list,
            ),
            &mut self.controls,
        );
        if let Some(epoch) = epoch {
            runtime.set_frame_epoch(epoch);
        }
        (runtime, self.live_mount.as_mut())
    }

    fn suspend(&mut self) {
        self.focused = self.tree.focused().or(self.focused);
        let focused: Vec<_> = self.tree.focused_seats().collect();
        for (seat, target) in focused {
            if self
                .controls
                .part_owner(target)
                .and_then(|owner| self.controls.state(owner.control()))
                .is_some_and(|state| state.draft_phase() == Some(DraftPhase::Editing))
            {
                let _ = self.controls.handle(
                    &mut self.tree,
                    &mut self.store,
                    self.root,
                    ControlInput::new(
                        target,
                        ChangeSource::Programmatic,
                        seat,
                        ControlEvent::Cancel,
                    ),
                );
            }
        }
        self.tree.suspend_input(self.root);
        self.active_touches.clear();
        self.retire_control_gesture(InputEvent::WindowFocus(false));
        self.tree.set_focus(None);
    }

    fn retire_control_gesture(&mut self, event: InputEvent) {
        let before = self.controls.capture_input(&self.tree, &event);
        self.controls.route_host_input(
            &mut self.tree,
            &mut self.store,
            self.root,
            &event,
            before,
            &mut InputResponse::default(),
        );
    }
}

fn frame_input(root: NodeId, surface: UiSurface, dt: f32) -> SurfaceFrameInput {
    SurfaceFrameInput::new(
        root,
        ViewportMetrics::new(surface.logical_size().into()),
        surface.scale_factor(),
        dt,
    )
    .for_surface(surface)
}

struct AppLayout<'a, A> {
    app: &'a mut A,
    surface: SurfaceId,
    #[cfg(feature = "devtools")]
    root: NodeId,
    live_mount: Option<&'a mut crate::LiveMount>,
    #[cfg(feature = "devtools")]
    inspector: &'a mut HostInspector,
}

impl<A: HostApp> AppLayout<'_, A> {
    fn solve(&mut self, input: SurfaceFrameInput, tree: &mut UiTree, text: &mut TextLayoutCache) {
        input.layout_with_measure(tree, text, app_measure(self.app, self.surface));
    }

    fn feedback(&mut self, runtime: &mut UiSurfaceRuntime<'_>) -> Result<(), HostError> {
        let result = mounts::flush_surface_mounts(
            self.app,
            self.surface,
            runtime,
            self.live_mount.as_deref_mut(),
        );
        #[cfg(feature = "devtools")]
        for instance in runtime.take_retired_bundles() {
            self.inspector.forget_unmounted_bundle(instance);
        }
        result.map_err(HostError::from)
    }
}

fn app_measure(
    app: &mut impl HostApp,
    surface: SurfaceId,
) -> impl FnMut(
    NodeId,
    &NodeKind,
    ResolvedTextStyle<'_>,
    Size<Option<f32>>,
    Size<AvailableSpace>,
) -> Size<f32> {
    move |node, kind, style, known, available| {
        app.measure(surface, node, kind, style, known, available)
    }
}

records! {
    /// Operation to apply on the native event loop.
    #[derive(Debug)]
    #[non_exhaustive]
    pub enum HostCommand {
        /// Present a surface in a new native window.
        OpenWindow {
            /// Registered surface to present.
            surface: SurfaceId,
            /// Initial window properties.
            config: HostConfig,
        },
        /// Reconfigure the primary dock's top and bottom surfaces on the event loop.
        SetWindowChromeSlots(WindowChromeSlots),
        /// Float a pane inside the docking workspace.
        FloatPane(SurfaceId),
        /// Presents a dock pane in its own native window while retaining its logical state.
        TearOutPane(SurfaceId),
        /// Return a floating pane to the dock.
        DockPane(SurfaceId),
        /// Close the specified dock tab.
        CloseTab(SurfaceId),
        /// Bring the requested surface into view.
        Show(SurfaceId),
        /// Opens a menu with keyboard navigation and light dismissal.
        OpenPopup(NativePopup),
        /// Opens a popup with an explicit activation and dismissal policy.
        OpenPopupWithPolicy {
            /// Surface and anchor for the popup.
            popup: NativePopup,
            /// Popup activation and dismissal rules.
            policy: NativePopupPolicy,
        },
        /// Closes the popup currently presented for this surface.
        ClosePopup(SurfaceId),
        /// Closes a captured opening if it is still current.
        ClosePopupOpening(PopupOpening),
        /// Opens a declaratively anchored menu, promoting to a native popup or falling
        /// back to the window overlay portal when global positioning is unavailable.
        OpenAnchoredMenu(AnchoredMenuPopup),
        /// Closes an anchored menu presented as a native popup, overlay portal, or in-tree fallback.
        CloseAnchoredMenu(SurfaceId),
        /// Change the UI zoom of a window.
        Zoom {
            /// Window to rescale.
            window: HostWindowId,
            /// Requested zoom multiplier.
            factor: f64,
        },
        /// Delivers the committed workspace to [`HostApp::workspace_snapshot`].
        SnapshotWorkspace,
        /// Schedule a frame for this surface.
        Redraw(SurfaceId),
        /// Exports the bounded presentation history through [`HostApp::blackbox_snapshot`].
        SnapshotBlackbox,
        /// Drops host-owned GPU presentation resources while retaining logical surfaces.
        #[cfg(feature = "backend-wgpu")]
        SuspendGraphics,
        /// Rebuilds GPU presentation resources and requests a frame on each visible window.
        #[cfg(feature = "backend-wgpu")]
        ResumeGraphics,
        /// Flushes mounted bindings and native semantics. Visual changes schedule a redraw.
        FlushSemantics(SurfaceId),
        /// Release the vector layer associated with a texture.
        #[cfg(feature = "vello")]
        RemoveVelloLayer(fret_render::TextureId),
        /// Acquires capture in the focused window, or releases that window's capture.
        SetPointerLock {
            /// Window owning the pointer lock.
            window: HostWindowId,
            /// Requested capture owner or release state.
            owner: LockOwner,
        },
        /// Sets the native title. Titles containing NUL bytes are reported to [`HostApp::on_error`].
        SetTitle {
            /// Window to rename.
            window: HostWindowId,
            /// New native title.
            title: String,
        },
        /// Replace or clear the window icon.
        SetIcon {
            /// Window to update.
            window: HostWindowId,
            /// Icon to install, or `None` to clear it.
            icon: Option<Icon>,
        },
        /// Change the maximized state.
        SetMaximized {
            /// Window to update.
            window: HostWindowId,
            /// Whether to maximize the window.
            maximized: bool,
        },
        /// Change the minimized state.
        SetMinimized {
            /// Window to update.
            window: HostWindowId,
            /// Whether to minimize the window.
            minimized: bool,
        },
        /// Enter or leave fullscreen presentation.
        SetFullscreen {
            /// Window to update.
            window: HostWindowId,
            /// Fullscreen mode, or `None` to restore windowed presentation.
            fullscreen: Option<Fullscreen>,
        },
        /// Issue from the mouse press on a custom title bar.
        DragWindow {
            /// Window to move interactively.
            window: HostWindowId,
        },
        /// Issue from the mouse press on a custom resize handle.
        DragResizeWindow {
            /// Window to resize interactively.
            window: HostWindowId,
            /// Edge or corner being dragged.
            direction: ResizeDirection,
        },
        /// Change a window's stacking level.
        SetWindowLevel {
            /// Window to restack.
            window: HostWindowId,
            /// Requested stacking level.
            level: WindowLevel,
        },
        /// Request or withdraw a platform attention signal.
        RequestUserAttention {
            /// Window requesting attention.
            window: HostWindowId,
            /// Attention level, or `None` to withdraw.
            request: Option<UserAttentionType>,
        },
        /// Updates the native document-edited indicator on macOS.
        SetDocumentEdited {
            /// Window representing the document.
            window: HostWindowId,
            /// Whether the document has unsaved changes.
            edited: bool,
        },
        /// Request closure of the entire session.
        Exit,
    }
    /// Message delivered to the native event loop.
    #[derive(Debug)]
    #[non_exhaustive]
    pub enum HostEvent {
        /// Service pending external driver work.
        #[cfg(feature = "external-driver")]
        ExternalDriver,
        /// Process a native accessibility event.
        Accessibility {
            /// Native window receiving the event.
            window_id: WindowId,
            /// Accessibility adapter notification.
            event: AccessEvent,
        },
        /// Handle a GPU error or device loss.
        #[cfg(feature = "backend-wgpu")]
        GpuError {
            /// Reporting device generation.
            device: Arc<DeviceErrorState>,
            /// Backend diagnostic.
            error: Arc<str>,
            /// Whether the device was lost.
            lost: bool,
        },
        /// A visible dock group header button was activated.
        DockHeaderAction {
            /// Window containing the dock group.
            window: HostWindowId,
            /// Group containing the activated header.
            node: DockNodeId,
            /// Activated header control.
            action: HeaderActionId,
        },
        /// Execute an ordered batch of host operations.
        Commands(Vec<HostCommand>),
        /// A window's submitted GPU work has drained.
        GpuDrained(HostWindowId),
        /// Resolve a previously deferred close request.
        ResolveClose {
            /// Original close scope and generation.
            plan: ClosePlan,
            /// Application decision for that scope.
            decision: CloseDecision,
        },
    }
}

/// Sends commands and other host events to a running native session.
#[derive(Clone)]
pub struct HostEventProxy {
    pending: Arc<Mutex<Option<PendingHostEvents>>>,
    wake: EventLoopProxy,
}

impl std::fmt::Debug for HostEventProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostEventProxy").finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct PendingHostEvents {
    queue: VecDeque<QueuedHostEvent>,
    // Only the uninterrupted redraw suffix of the queue can absorb another redraw.
    redraws: HashSet<SurfaceId>,
    queued_work: usize,
    drain_scheduled: bool,
}

#[derive(Debug)]
enum QueuedHostEvent {
    Commands(std::vec::IntoIter<HostCommand>),
    Event(HostEvent),
}

#[derive(Debug)]
struct HostEventReceiver {
    proxy: HostEventProxy,
    drained_this_tick: bool,
    resume_next_tick: bool,
}

impl HostEventProxy {
    fn wake_on_publication(&self, store: &mut fret_data::DataStore, surface: SurfaceId) {
        let proxy = self.clone();
        store.set_fallback_waker(move || {
            let _ = proxy.send_event(HostEvent::Commands(vec![HostCommand::Redraw(surface)]));
        });
    }

    fn channel(wake: EventLoopProxy) -> (Self, HostEventReceiver) {
        let proxy = Self {
            pending: Arc::new(Mutex::new(Some(PendingHostEvents::default()))),
            wake,
        };
        let receiver = HostEventReceiver {
            proxy: proxy.clone(),
            drained_this_tick: false,
            resume_next_tick: false,
        };
        (proxy, receiver)
    }

    /// Enqueues the event in order. Consecutive redraws share one command per surface.
    pub fn send_event(&self, event: HostEvent) -> Result<(), mpsc::SendError<HostEvent>> {
        let wake = {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(pending) = pending.as_mut() else {
                return Err(mpsc::SendError(event));
            };
            let queued = match event {
                HostEvent::Commands(mut commands) => {
                    if commands.is_empty() {
                        pending.redraws.clear();
                    } else {
                        commands.retain(|command| match command {
                            HostCommand::Redraw(surface) => pending.redraws.insert(*surface),
                            _ => {
                                pending.redraws.clear();
                                true
                            }
                        });
                        if commands.is_empty() {
                            return Ok(());
                        }
                        if commands.capacity() > commands.len().saturating_mul(2) {
                            commands.shrink_to_fit();
                        }
                    }
                    pending.queued_work += commands.len().max(1);
                    QueuedHostEvent::Commands(commands.into_iter())
                }
                event => {
                    pending.redraws.clear();
                    pending.queued_work += 1;
                    QueuedHostEvent::Event(event)
                }
            };
            let wake = !pending.drain_scheduled
                && (pending.queue.is_empty() || matches!(queued, QueuedHostEvent::Event(_)));
            pending.queue.push_back(queued);
            wake
        };
        if wake {
            self.wake.wake_up();
        }
        Ok(())
    }
}

impl PendingHostEvents {
    fn take(&mut self, budget: usize) -> Option<(HostEvent, usize)> {
        let commands: Vec<_> = match self.queue.front_mut()? {
            QueuedHostEvent::Commands(commands) if commands.len() > budget => {
                commands.take(budget).collect()
            }
            _ => match self.queue.pop_front()? {
                QueuedHostEvent::Commands(commands) => commands.collect(),
                QueuedHostEvent::Event(event) => {
                    self.queued_work -= 1;
                    return Some((event, 1));
                }
            },
        };
        let count = commands.len().max(1);
        self.queued_work -= count;
        let drained_redraws = self.redraws.len().saturating_sub(self.queued_work);
        for command in commands.iter().rev().take(drained_redraws) {
            if let HostCommand::Redraw(surface) = command {
                self.redraws.remove(surface);
            }
        }
        Some((HostEvent::Commands(commands), count))
    }
}

impl HostEventReceiver {
    fn take(&self, budget: usize) -> Option<(HostEvent, usize)> {
        self.proxy
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()?
            .take(budget)
    }

    fn start_tick(&mut self) -> bool {
        self.drained_this_tick = false;
        std::mem::take(&mut self.resume_next_tick)
    }

    fn drain(&mut self, mut budget: usize, mut handle: impl FnMut(HostEvent)) {
        if std::mem::replace(&mut self.drained_this_tick, true) {
            return;
        }
        if let Some(pending) = self
            .proxy
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            pending.drain_scheduled = true;
        }
        while budget != 0 {
            let Some((event, count)) = self.take(budget) else {
                return;
            };
            budget -= count;
            handle(event);
        }
    }

    fn finish_tick(&mut self) -> bool {
        let mut pending = self
            .proxy
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(pending) = pending.as_mut() else {
            return false;
        };
        self.resume_next_tick = !pending.queue.is_empty();
        pending.drain_scheduled = self.resume_next_tick;
        self.resume_next_tick
    }

    #[cfg(test)]
    fn try_recv(&self) -> Result<HostEvent, mpsc::TryRecvError> {
        self.take(usize::MAX)
            .map(|(event, _)| event)
            .ok_or(mpsc::TryRecvError::Empty)
    }

    #[cfg(test)]
    fn try_iter(&self) -> impl Iterator<Item = HostEvent> + '_ {
        std::iter::from_fn(|| self.try_recv().ok())
    }
}

impl Drop for HostEventReceiver {
    fn drop(&mut self) {
        let pending = self
            .proxy
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(pending);
    }
}

/// How the host schedules subsequent frames.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RedrawPolicy {
    /// Wait for an explicit redraw or wake demand.
    #[default]
    OnDemand,
    /// Request another frame after each presentation.
    Continuous,
}

/// Schedules this surface and any other surfaces affected by the same application update.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct FrameRequests {
    /// Scheduling policy for this surface.
    pub redraw: RedrawPolicy,
    /// Additional surfaces affected by the update.
    pub siblings: Vec<SurfaceId>,
}

impl FrameRequests {
    /// Schedules the current surface and redraws the supplied sibling surfaces.
    pub fn new(redraw: RedrawPolicy, siblings: Vec<SurfaceId>) -> Self {
        Self { redraw, siblings }
    }
}

/// Distinguishes closing one native window from leaving the entire session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    /// Only the requested window is closing.
    Window,
    /// The entire host session is exiting.
    SessionExit,
}

/// Application response to a close request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseDecision {
    /// Approve the current close plan.
    Allow,
    /// Keep the window open.
    Cancel,
    /// Await a later decision for the same plan.
    Defer,
}

/// Generation-bound set of surfaces covered by a close decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosePlan {
    window: HostWindowId,
    generation: u64,
    surfaces: Vec<SurfaceId>,
}

impl ClosePlan {
    /// Window whose contents are covered by the plan.
    pub const fn window(&self) -> HostWindowId {
        self.window
    }

    /// Surfaces covered by this approval, including live inactive and pending tabs.
    pub fn surfaces(&self) -> &[SurfaceId] {
        &self.surfaces
    }
}

/// How surface activation affects the current document.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceRole {
    /// Window chrome is utility UI. Other surfaces activate documents.
    Automatic,
    /// Activate this surface as a document.
    #[default]
    Document,
    /// Preserve the previous document on activation.
    Utility,
}

/// Most recently active document and its containing window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveDocumentPane {
    window: HostWindowId,
    surface: SurfaceId,
}

impl ActiveDocumentPane {
    /// Window hosting the active document.
    pub fn window(&self) -> HostWindowId {
        self.window
    }

    /// Document surface in that window.
    pub fn surface(&self) -> SurfaceId {
        self.surface
    }
}

/// Application callbacks for native lifecycle, input, rendering and command delivery.
pub trait HostApp {
    /// Notifies the application when a native window moves to a new outer physical position.
    fn on_window_moved(&mut self, _id: HostWindowId, _position: [i32; 2], _scale: f32) {}

    /// Opt a detached pane into client chrome at tear-out and workspace restore.
    /// The pane owns the titlebar's visuals in its full-size client area.
    fn popout_titlebar(&self, _surface: SurfaceId) -> Option<PopoutTitlebar> {
        None
    }

    /// Recompute native logical hit regions after layout, including changes to
    /// scale, direction and the pane tree. Return None while geometry is unavailable.
    fn layout_popout_titlebar(
        &self,
        surface: SurfaceId,
        ui: &HostedSurface,
        _coordinates: SurfaceCoordinates,
    ) -> Option<PopoutTitlebar> {
        self.popout_titlebar(surface)
            .map(|bar| bar.with_direction(ui.tree.resolved_layout_direction(ui.root)))
    }

    /// Install the native adapter while the window is still hidden. Return
    /// Ok(None) for client-only handling or an owned teardown on success.
    /// The adapter must consult the live geometry for each WM_NCHITTEST.
    #[cfg(target_os = "windows")]
    fn install_popout_hit_test(
        &mut self,
        _id: HostWindowId,
        _window: &dyn winit::window::Window,
        _titlebar: LivePopoutTitlebar,
    ) -> Result<Option<PopoutHitTestRegistration>, String> {
        Ok(None)
    }

    /// Handle driver startup and announce the listening endpoint by default.
    #[cfg(feature = "external-driver")]
    fn external_driver_ready(
        &mut self,
        report: &automation::ExternalDriverReport,
    ) -> Result<(), automation::ExternalDriverError> {
        report.announce_socket()
    }

    /// Transfers session-owned platform providers into the application before startup.
    fn install_platform_services(&mut self, _services: crate::services::PlatformServices) {}

    /// Refresh a native menu projection when an explicit redraw targets a hidden
    /// owner. The owner may have a new command context without a paint pass.
    fn refresh_native_menu(&mut self, _surface: SurfaceId, _ui: &mut HostedSurface) {}

    /// Poll the owning surface's native menu bridge on a platform wake, including
    /// inactive dock tabs. Pending actions settle immediately, outside painting.
    fn on_native_menu(&mut self, _surface: SurfaceId, _ui: &mut HostedSurface) {}

    /// Observes window-level preferences before preparing the primary dock layout.
    fn dock_environment(&mut self, _preferences: &HostEnvironment) {}

    /// Current logical window metrics, including application locale and text zoom overrides.
    fn dock_metrics(&self) -> Option<DockMetrics> {
        None
    }

    /// Opt in only when external work is signalled with `Redraw`, a sibling
    /// request, or `pane_has_pending_work`. Idle panes keep their last draw list.
    fn pane_scheduling(&self, _surface: SurfaceId) -> PaneScheduling {
        PaneScheduling::AlwaysBeforeFrame
    }

    /// App-owned mount changes or other work outside the tree and store.
    fn pane_has_pending_work(&self, _surface: SurfaceId) -> bool {
        false
    }

    /// Logical content constraints sampled once per pane while preparing a dock frame.
    /// Return None for the default 96 by 68 minimum. Include any content zoom here.
    fn pane_sizing(&self, _surface: SurfaceId) -> Option<dockspace::PaneSizing> {
        None
    }

    /// Called before parking the event loop. Return true to request a workspace snapshot.
    /// Compare durable counters only within the same installed workspace.
    fn wants_workspace_snapshot(&mut self, _durable_version: u64) -> bool {
        false
    }

    /// Receives a registered dock header activation from a pointer or assistive technology.
    fn on_dock_header_action(&mut self, _group: DockNodeId, _action: HeaderActionId) {}

    /// A custom dock palette. Native high-contrast preferences take precedence.
    fn dock_chrome_theme(&self) -> Option<DockChromeTheme> {
        None
    }

    /// Mounts for the default surface flush and DevTools.
    fn frame_mounts(&mut self, _id: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
        std::iter::empty()
    }

    /// Supplies mounts for surfaces without a builder mount. Surfaces created with
    /// [crate::AppHost::with_mount] call [Self::flush_live_mounts] instead.
    ///
    /// Override this to call [`UiSurfaceRuntime::flush_with_mount_deltas`] for external kit
    /// controllers. Supply all interdependent mounts in a single runtime flush. See
    /// [`HostedSurface::flush_with_mount_deltas`] for tracking and unmount
    /// behavior. Include any direct mounts through [`UiSurfaceRuntime::flush`].
    /// Expose the mounts through [`Self::frame_mounts`] for DevTools. This hook also runs
    /// during layout feedback and can check [`UiSurfaceRuntime::is_layout_feedback`] before
    /// collecting input or other frame-only work.
    fn flush_surface_mounts(
        &mut self,
        id: SurfaceId,
        runtime: &mut UiSurfaceRuntime<'_>,
    ) -> Result<(), BlueprintError> {
        runtime.flush(self.frame_mounts(id))
    }

    /// Publishes a builder mount together with all application mounts, including layout feedback.
    /// Override this hook for external controllers. Call [crate::LiveMount::flush_with_mount_deltas]
    /// once with the other mounts and the controller's receiver. Pass [] when the
    /// builder owns the only mount. Expose application mounts in [Self::frame_mounts]
    /// for DevTools and check [UiSurfaceRuntime::is_layout_feedback] for frame-only work.
    fn flush_live_mounts(
        &mut self,
        id: SurfaceId,
        runtime: &mut UiSurfaceRuntime<'_>,
        mount: &mut crate::LiveMount,
    ) -> Result<(), BlueprintError> {
        mount.flush_with_mount_deltas(runtime, self.frame_mounts(id), |_, _, _, _| {})
    }

    /// Runs after a builder-owned source mount flush, including layout feedback.
    /// Use this to validate retained event routes or restore focus after layout.
    fn after_source_flush(
        &mut self,
        _id: SurfaceId,
        _runtime: &mut UiSurfaceRuntime<'_>,
        _mount: &mut MountedBundle,
    ) -> Result<(), BlueprintError> {
        Ok(())
    }

    /// Delivers the credential for a newly opened native or in-tree popup.
    /// Each reopen receives a new credential. Use [`HostCommand::ClosePopupOpening`]
    /// through [`HostEventProxy`] to close that opening from deferred work.
    fn on_popup_opened(&mut self, _surface: SurfaceId, _opening: PopupOpening) {}

    /// Prepares or lazily materializes surface content before the host samples clocks,
    /// applies environment preferences, captures input fences, or runs automation queries.
    fn prepare_surface(&mut self, _id: SurfaceId, _ui: &mut HostedSurface) {}

    /// Runs before the session destroys a surface, while its tree and store are still available.
    /// Application-owned mounts can unmount here and dispatch their final deltas.
    fn on_surface_destroyed(&mut self, _id: SurfaceId, _ui: &mut HostedSurface) {}

    /// Register up to eight node overlays after layout, including on clean frames.
    /// Use [`crate::PaintOverlayMux::set_fallback`] to dispatch additional nodes from
    /// persistent application storage. An empty mux delegates to `paint_overlay`.
    /// Both hooks borrow application state only for the current surface.
    fn paint_overlays<'a>(&'a mut self, _id: SurfaceId, _mux: &mut crate::PaintOverlayMux<'a>) {}

    /// Borrows a painter for overlays drawn after a widget's children in this surface.
    /// Invalidate paint or request an animation frame when application-owned overlay state changes.
    fn paint_overlay(&mut self, _id: SurfaceId) -> Option<&mut dyn PaintOverlay> {
        None
    }

    /// Borrows a resolver for coordinate-dependent widget cursors on this surface.
    fn cursor_resolver(&self, _id: SurfaceId) -> Option<&CursorResolver<'_>> {
        None
    }

    /// Stages committed virtual collection windows before native accessibility publication.
    /// Clear a window with [`Accessibility::clear_virtual_viewport`] when its collection retires.
    fn publish_virtual_viewports(
        &mut self,
        _id: SurfaceId,
        _ui: &HostedSurface,
        _bridge: &mut Accessibility,
    ) {
    }

    /// Handles a native reveal for a published virtual item. Resolve the key against the
    /// current collection, reveal the item with the requested alignment, and settle focus
    /// when requested. Return true if the owner accepted the request.
    fn reveal_virtual_item(
        &mut self,
        _id: SurfaceId,
        _ui: &mut HostedSurface,
        _reveal: VirtualReveal,
        _key: &str,
    ) -> bool {
        false
    }

    /// Synchronizes a custom text surface's [`ImePublication`] on `ui` before the native
    /// window settles OS IME state.
    fn sync_custom_ime(
        &mut self,
        _id: SurfaceId,
        _ui: &mut HostedSurface,
        _text: &mut TextLayoutCache,
    ) {
    }

    /// Publish all custom text leaves before the retained projection runs.
    fn publish_custom_text_a11y(
        &mut self,
        _id: SurfaceId,
        _ui: &HostedSurface,
        _text: &mut TextLayoutCache,
        _bridge: &mut Accessibility,
    ) {
    }

    /// Route an authorized text action to the owner of the retained slot.
    fn custom_text_action(
        &mut self,
        _id: SurfaceId,
        _ui: &mut HostedSurface,
        _node: NodeId,
        _action: fret_core::text::TextA11yAction,
    ) -> bool {
        false
    }

    /// Schedule a caret reveal in the owning viewport on its next layout.
    fn reveal_custom_text(
        &mut self,
        _id: SurfaceId,
        _ui: &mut HostedSurface,
        _node: NodeId,
    ) -> bool {
        false
    }

    /// Apply one stamped request through [`crate::TextSurfaceHostBridge::apply_input`].
    /// Return the target's outcome. A pending proposal remains owned by the app.
    /// Request redraw on settlement so `sync_custom_ime` publishes the decision.
    fn custom_text_input(
        &mut self,
        _id: SurfaceId,
        _ui: &mut HostedSurface,
        _node: NodeId,
        _request: fret_core::text::TextInputRequest,
    ) -> Result<fret_core::text::TextInputOutcome, fret_core::text::TextInputError> {
        Err(fret_core::text::TextInputError::Unavailable)
    }

    /// Returns the intrinsic content size of a non-text leaf in logical pixels.
    ///
    /// Layout may probe with different constraints. Use a definite `available.width` to measure
    /// height at the content width. Mark the node with [`fret_core::DirtyFlags::LAYOUT`] when
    /// application-owned measurement inputs change. The default returns zero.
    fn measure(
        &mut self,
        _surface: SurfaceId,
        _node: NodeId,
        _kind: &NodeKind,
        _style: ResolvedTextStyle<'_>,
        _known: Size<Option<f32>>,
        _available: Size<AvailableSpace>,
    ) -> Size<f32> {
        Size::ZERO
    }

    accessors! {
        /// Receive a proxy for posting work once the host event loop is ready.
        fn ready(&mut self, _proxy: HostEventProxy) -> () = ();
        #[cfg(feature = "backend-wgpu")]
        /// Drops application-owned GPU allocations when the device is lost or graphics are suspended.
        /// Keep the source data needed to rebuild them in `on_gpu_recovered`.
        fn purge_gpu_resources(&mut self) -> () = ();
        #[cfg(feature = "backend-wgpu")]
        /// Supplies the engine's replacement GPU after a shared device is lost, including at startup.
        /// Called on the native event loop. The replacement must support every live window.
        /// Install the engine's callbacks with a fresh observer before returning the replacement.
        /// Return `None` if the device is unavailable. The host retries with a bounded backoff.
        fn recover_shared_gpu(&mut self, _lost: &DeviceErrorState) -> Option<SharedGpuConfig> = None;
        #[cfg(feature = "backend-wgpu")]
        /// Rebuilds application-owned device resources before the next frame on the replacement GPU.
        fn on_gpu_recovered(&mut self, _gpu: &mut SharedGpuContext) -> () = ();
        /// Returns true to consume an event before the surface handles it.
        fn intercept_input(&mut self, _id: SurfaceId, _ui: &mut HostedSurface, _event: &InputEvent) -> bool = false;
        /// Receives the native device identity before dispatch, or the default device for unstamped events.
        fn intercept_input_for_device(
            &mut self, id: SurfaceId, ui: &mut HostedSurface, _device: fret_core::InputDeviceId, event: &InputEvent,
        ) -> bool = self.intercept_input(id, ui, event);
        /// Claims a validated accessibility request before the built-in widget controller.
        /// For a relative numeric action, the proposed value uses current surface state.
        fn handle_semantic_action(&mut self, _id: SurfaceId, _ui: &mut HostedSurface, _request: SemanticActionRequest) -> bool = false;
        #[cfg(feature = "backend-wgpu")]
        /// Registers target-specific resources before the surface's GPU frame callback.
        /// The target reflects the composition attachment, including SDR conversion.
        fn prepare_gpu_target(&mut self, _id: SurfaceId, _gpu: &mut SharedGpuContext, _target: fret_wgpu::PassTargetKey) -> () = ();
        #[cfg(feature = "backend-wgpu")]
        /// Prepares application resources after mount publication and before WGPU rendering.
        /// Window layout settles after this hook. Use the supplied input for current
        /// dimensions or [HostedSurface::layout_with_app] if resources need node bounds.
        /// Changes to source values schedule a new frame to publish their mounted bindings.
        fn before_frame(
            &mut self, _id: SurfaceId, _ui: &mut HostedSurface, _gpu: &mut SharedGpuContext,
            _encoder: &mut wgpu::CommandEncoder, _input: SurfaceFrameInput, _text: &mut TextLayoutCache,
        ) -> FrameRequests = FrameRequests::default();
        #[cfg(feature = "backend-cpu")]
        /// Prepares application resources after mount publication and before software rendering.
        /// Window layout settles after this hook. Use the supplied input for current
        /// dimensions or [HostedSurface::layout_with_app] if resources need node bounds.
        /// Changes to source values schedule a new frame to publish their mounted bindings.
        fn before_cpu_frame(
            &mut self, _id: SurfaceId, _ui: &mut HostedSurface, _cpu: &mut SharedCpuContext,
            _input: SurfaceFrameInput, _text: &mut TextLayoutCache,
        ) -> FrameRequests = FrameRequests::default();
        /// A visible surface may opt into stepping while running in ContinuousSim gear.
        fn sim_clock_active(&self, _id: SurfaceId) -> bool = false;
        /// Receives the current bounded blackbox history on request.
        fn blackbox_snapshot(&mut self, _frames: &[crate::BlackboxFrame]) -> () = ();
        /// Supplies platform preferences that are managed by the embedding application.
        fn environment(&mut self, _id: SurfaceId, _preferences: &mut HostEnvironment) -> () = ();
        #[cfg(feature = "vello")]
        /// Encode vector layers into the same submission as the UI pass.
        fn vector_frame(&mut self, _id: SurfaceId, _ui: &mut HostedSurface, _frame: VectorFrame<'_, '_>)
            -> Result<(), HostError> = Ok(());
        /// Runs after input routing with access to the clipboard shared by the session's windows.
        /// Controllers can inspect the event and claim its target or capture. Use
        /// `HostedSurface::take_published_actions` to consume the current host intents.
        fn on_actions(
            &mut self, _id: SurfaceId, _ui: &mut HostedSurface,
            _event: Option<&InputEvent>, _response: &mut InputResponse, _clipboard: &mut ClipboardService,
            _text: &mut TextLayoutCache,
        ) -> Vec<HostCommand> = Vec::new();
        /// Receives queued actions with the logical dock ID and their original tree and root.
        fn unhandled_action(&mut self, _id: SurfaceId, _action: UiAction) -> () = ();
        /// Receives the edit envelope when the application leaves an action unhandled.
        fn unhandled_published_action(&mut self, id: SurfaceId, action: PublishedAction) -> () = {
            self.unhandled_action(id, action.action);
        };
        /// Approves a sandboxed event action before the complete handler is published.
        fn confirm_authored_action(&mut self, _id: SurfaceId, _event: &fret_core::AuthoredEvent,
            _action: fret_core::ActionId, _prompt: &str) -> bool = false;
        /// Decides a modal dismissal before it changes focus, drafts, or the layer stack.
        fn accept_dismiss_attempt(&mut self, _id: SurfaceId, _ui: &HostedSurface, _attempt: fret_core::behaviors::DismissAttempt) -> bool = true;
        /// Deliver interaction cues emitted by a surface.
        fn on_cues(&mut self, _id: SurfaceId, _cues: &[UiCue]) -> () = ();
        /// Optionally collects a snapshot of renderer batch boundaries for this frame.
        #[cfg(feature = "backend-wgpu")]
        fn wants_batch_trace(&self, _id: SurfaceId) -> bool = false;
        /// Inspect the batch boundaries requested for this GPU frame.
        #[cfg(feature = "backend-wgpu")]
        fn batch_trace(&mut self, _id: SurfaceId, _trace: &mut dyn Iterator<Item = fret_wgpu::BatchBreak>) -> () = ();
        /// Receives a successfully presented WGPU frame.
        #[cfg(feature = "backend-wgpu")]
        fn presented(&mut self, _surface: SurfaceId, _window: HostWindowId, _stats: FrameStats)
            -> Vec<HostCommand> = Vec::new();
        /// Replaces the window's compositor plane placements in paint order after presentation.
        /// The application owns plane content, clipping, z-order, and teardown. An empty slice
        /// clears any previous placements, including on graphics suspension or window retirement.
        #[cfg(feature = "backend-wgpu")]
        fn compositor_layers(&mut self, _window: HostWindowId,
            _target: &dyn raw_window_handle::HasWindowHandle,
            _placements: &[crate::CompositorLayerPlacement]) -> () = ();
        #[cfg(feature = "backend-cpu")]
        /// Receives a successfully presented software frame and its capability counters.
        fn cpu_presented(&mut self, _surface: SurfaceId, _window: HostWindowId, _stats: fret_cpu::CpuFrameStats)
            -> Vec<HostCommand> = Vec::new();
        /// Approve, veto or defer a window or session close plan.
        fn on_close(&mut self, _plan: &ClosePlan, _reason: CloseReason) -> CloseDecision = CloseDecision::Allow;
        /// Receives the solved dock surface after native presentation.
        fn dock_presented(&mut self, _window: HostWindowId, _surface: &SolvedSurface) -> () = ();
        /// Override the title displayed for a dock pane.
        fn pane_title(&self, _surface: SurfaceId) -> Option<&str> = None;
        /// Classifies focused surfaces. Automatic treats committed window chrome as utility UI.
        fn surface_role(&self, _surface: SurfaceId) -> SurfaceRole = SurfaceRole::Automatic;
        /// Supplies the committed document fallback for command contexts, including detached tools.
        fn active_document_context(&mut self, _document: Option<ActiveDocumentPane>) -> () = ();
        /// Receives the snapshot requested by [`HostCommand::SnapshotWorkspace`].
        fn workspace_snapshot(&mut self, _json: Vec<u8>) -> () = ();
        /// Recreate a saved tab by its stable surface identity.
        fn restore_tab(&mut self, _id: SurfaceId) -> Option<HostedSurface> = None;
        /// Report whether content at a point permits dock interactions.
        fn pointer_clearance(&mut self, _id: SurfaceId, _ui: &HostedSurface, _point: [f32; 2])
            -> PointerClearance = PointerClearance::Unobstructed;
        /// Receive a diagnostic for a native window operation.
        fn on_error(&mut self, _window: HostWindowId, error: &str) -> () = eprintln!("Fret: {error}");
    }
}

impl HostApp for () {}

// Keep the native presentation timestamp supplied by the backend. A redraw can
// return successfully without presenting (occlusion, resize or device loss).
struct SessionDriver {
    core: HostSessionDriver,
    startup: Option<Arc<StartupTrace>>,
}

impl std::ops::Deref for SessionDriver {
    type Target = HostSessionDriver;
    fn deref(&self) -> &Self::Target {
        &self.core
    }
}

impl std::ops::DerefMut for SessionDriver {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.core
    }
}

impl SessionDriver {
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    fn note_presented(&mut self, real: Instant, window: HostWindowId, surface: SurfaceId) {
        self.core.note_presented(real, window, surface);
        if let Some(trace) = self.startup.take() {
            trace.report(real);
        }
    }
}

#[cfg_attr(
    not(any(feature = "backend-wgpu", feature = "backend-cpu")),
    allow(dead_code)
)]
#[derive(Debug)]
struct StartupTrace {
    start: Instant,
    phases: Mutex<StartupPhases>,
}

#[cfg(feature = "backend-wgpu")]
#[derive(Debug)]
struct StartupSpan {
    thread: std::thread::ThreadId,
    stage: fret_wgpu::PrepareStage,
    pipeline: Option<fret_wgpu::PipelineInfo>,
    start: Instant,
    children: std::time::Duration,
}

#[cfg_attr(
    not(any(feature = "backend-wgpu", feature = "backend-cpu")),
    allow(dead_code)
)]
#[derive(Debug, Default)]
struct StartupPhases {
    instance: std::time::Duration,
    window: std::time::Duration,
    surface: std::time::Duration,
    adapter_device: std::time::Duration,
    renderer: std::time::Duration,
    fonts: std::time::Duration,
    font_wait: std::time::Duration,
    layout: std::time::Duration,
    prepare: std::time::Duration,
    submit: std::time::Duration,
    #[cfg(feature = "backend-wgpu")]
    prepare_stack: Vec<StartupSpan>,
    #[cfg(feature = "backend-wgpu")]
    pipeline_start: Option<Instant>,
    #[cfg(all(test, feature = "backend-wgpu"))]
    compiled: Vec<fret_wgpu::PipelineInfo>,
    backend: Option<String>,
    adapter: Option<String>,
    dx12_compiler: Option<String>,
    cache_attached: bool,
    shader_module: std::time::Duration,
    pipeline_work: std::time::Duration,
    pipeline_wall: std::time::Duration,
    geometry: std::time::Duration,
    glyph: std::time::Duration,
    upload: std::time::Duration,
    shader_module_count: usize,
    pipeline_count: usize,
    target_format: Option<String>,
    #[cfg(feature = "backend-wgpu")]
    renderer_start: Option<Instant>,
    #[cfg(feature = "backend-wgpu")]
    submit_start: Option<Instant>,
}

impl StartupTrace {
    fn from_env(value: Option<&std::ffi::OsStr>) -> Option<Arc<Self>> {
        Self::enabled(value.and_then(std::ffi::OsStr::to_str).is_some_and(|s| {
            let s = s.trim();
            !s.is_empty()
                && !["0", "false", "off"]
                    .iter()
                    .any(|flag| s.eq_ignore_ascii_case(flag))
        }))
    }

    fn enabled(enabled: bool) -> Option<Arc<Self>> {
        enabled.then(|| {
            Arc::new(Self {
                start: Instant::now(),
                phases: Mutex::default(),
            })
        })
    }

    fn phases(&self) -> std::sync::MutexGuard<'_, StartupPhases> {
        self.phases.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(feature = "backend-wgpu")]
    fn begin_stage(
        &self,
        stage: fret_wgpu::PrepareStage,
        pipeline: Option<fret_wgpu::PipelineInfo>,
    ) {
        let mut phases = self.phases();
        let start = Instant::now();
        if stage == fret_wgpu::PrepareStage::Pipeline {
            phases.pipeline_start.get_or_insert(start);
        }
        phases.prepare_stack.push(StartupSpan {
            thread: std::thread::current().id(),
            stage,
            pipeline,
            start,
            children: std::time::Duration::ZERO,
        });
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    fn report(&self, presented: Instant) {
        let p = self.phases();
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
        eprintln!(
            concat!(
                "FRET_STARTUP_TRACE instance_ms={:.3} window_ms={:.3} surface_ms={:.3} ",
                "adapter_device_ms={:.3} renderer_ms={:.3} fonts_ms={:.3} font_wait_ms={:.3} ",
                "first_layout_ms={:.3} first_prepare_ms={:.3} first_submit_ms={:.3} total_to_present_ms={:.3} ",
                "shader_module_ms={:.3} pipeline_ms={:.3} pipeline_work_ms={:.3} pipeline_wall_ms={:.3} geometry_ms={:.3} glyph_ms={:.3} upload_ms={:.3} ",
                "prepare_other_ms={:.3} shader_module_count={} pipeline_count={} target_format={} ",
                "backend={} adapter={:?} WGPU_DX12_COMPILER={:?} cache_attached={}"
            ),
            ms(p.instance),
            ms(p.window),
            ms(p.surface),
            ms(p.adapter_device),
            ms(p.renderer),
            ms(p.fonts),
            ms(p.font_wait),
            ms(p.layout),
            ms(p.prepare),
            ms(p.submit),
            ms(presented.saturating_duration_since(self.start)),
            ms(p.shader_module),
            ms(p.pipeline_wall),
            ms(p.pipeline_work),
            ms(p.pipeline_wall),
            ms(p.geometry),
            ms(p.glyph),
            ms(p.upload),
            ms(p.prepare.saturating_sub(
                p.shader_module + p.pipeline_wall + p.geometry + p.glyph + p.upload
            )),
            p.shader_module_count,
            p.pipeline_count,
            p.target_format.as_deref().unwrap_or("none"),
            p.backend.as_deref().unwrap_or("none"),
            p.adapter.as_deref().unwrap_or("none"),
            p.dx12_compiler.as_deref().unwrap_or("unset"),
            p.cache_attached,
        );
    }
}

#[cfg(feature = "backend-wgpu")]
impl crate::surface::GpuStartupObserver for StartupTrace {
    fn prepare_target(&self, target: fret_wgpu::PassTargetKey) {
        self.phases().target_format = Some(format!("{:?}", target.color_format()));
    }
    fn pipeline_started(&self, info: fret_wgpu::PipelineInfo) {
        self.begin_stage(fret_wgpu::PrepareStage::Pipeline, Some(info));
    }
    fn prepare_started(&self, stage: fret_wgpu::PrepareStage) {
        self.begin_stage(stage, None);
    }
    fn prepare_finished(&self) {
        use fret_wgpu::PrepareStage;
        let thread = std::thread::current().id();
        let mut p = self.phases();
        let end = Instant::now();
        // Per-thread LIFO in a single small vector. Parallel compiles can finish in any order.
        let index = p
            .prepare_stack
            .iter()
            .rposition(|span| span.thread == thread)
            .expect("balanced GPU startup spans");
        let StartupSpan {
            stage,
            start,
            children,
            pipeline,
            ..
        } = p.prepare_stack.remove(index);
        let elapsed = end.saturating_duration_since(start);
        if let Some(parent) = p
            .prepare_stack
            .iter_mut()
            .rev()
            .find(|span| span.thread == thread)
        {
            parent.children += elapsed;
        }
        let own = elapsed.saturating_sub(children);
        match stage {
            PrepareStage::ShaderModule => {
                p.shader_module += own;
                p.shader_module_count += 1;
            }
            PrepareStage::Pipeline => {
                p.pipeline_work += own;
                p.pipeline_count += 1;
                // Sum the union of active intervals, excluding idle gaps between targets.
                if !p
                    .prepare_stack
                    .iter()
                    .any(|span| span.stage == PrepareStage::Pipeline)
                {
                    let first = p.pipeline_start.take().expect("active pipeline span");
                    p.pipeline_wall += end.saturating_duration_since(first);
                }
                if let Some(info) = pipeline {
                    #[cfg(test)]
                    p.compiled.push(info);
                    drop(p);
                    eprintln!(
                        "FRET_STARTUP_PSO label={} vs={} fs={} format={:?} ms={:.3}",
                        info.label(),
                        info.vertex_entry(),
                        info.fragment_entry(),
                        info.target().color_format(),
                        own.as_secs_f64() * 1000.0
                    );
                }
            }
            PrepareStage::Geometry => p.geometry += own,
            PrepareStage::Glyph => p.glyph += own,
            PrepareStage::Upload => p.upload += own,
            _ => {}
        }
    }
    fn renderer_started(&self) {
        self.phases().renderer_start = Some(Instant::now());
    }
    fn submit_started(&self) {
        self.phases().submit_start = Some(Instant::now());
    }
    fn submit_finished(&self) {
        let mut phases = self.phases();
        if let Some(start) = phases.submit_start.take() {
            // Count the first queue submission of each generation until the
            // first UI present, just like preparation across recovery attempts.
            phases.submit += start.elapsed();
        }
    }
}

#[cfg(all(test, any(feature = "backend-cpu", feature = "backend-wgpu")))]
#[test]
fn startup_trace_is_opt_in_and_consumed_only_by_first_present() {
    assert!(StartupTrace::enabled(false).is_none());
    assert!(StartupTrace::from_env(None).is_none());
    for value in ["", " ", "0", "FALSE", "FaLsE", "off", " Off "] {
        assert!(StartupTrace::from_env(Some(value.as_ref())).is_none());
    }
    for value in ["1", "True", "ON"] {
        assert!(StartupTrace::from_env(Some(value.as_ref())).is_some());
    }
    let mut driver = SessionDriver {
        core: HostSessionDriver::default(),
        startup: StartupTrace::enabled(true),
    };
    assert!(driver.startup.is_some());
    driver.core.enable_blackbox();
    for _ in 0..2 {
        driver.note_presented(Instant::now(), HostWindowId::PRIMARY, SurfaceId::ROOT);
        assert!(driver.startup.is_none());
    }
    assert_eq!(driver.blackbox(Instant::now()).count(), 2);
}

records! {
    /// Owns the surfaces, windows, rendering resources and event routing for one application.
    pub struct HostSession {
        #[cfg(feature = "external-driver")]
        external_driver: Option<automation::ExternalDriverConfig>,
        #[cfg(feature = "external-driver")]
        headless_active: SurfaceId,
        #[cfg(feature = "external-driver")]
        driver_denied_windows: HashMap<HostWindowId, std::sync::Weak<()>>,
        #[cfg(target_os = "windows")]
        modal_redraw: ModalRedraw,
        #[cfg(feature = "backend-wgpu")]
        spare_frame_stats: Option<Box<FrameStats>>,
        config: HostConfig, surfaces: Surfaces, windows: Windows,
        shared_store: Option<fret_data::SharedReadStore>, native: HashMap<WindowId, HostWindowId>,
        text: fonts::SessionFonts,
        dock: Option<Box<DockContainer>>, drag: MouseDrag, driver: SessionDriver,
        gamepads: Option<(SurfaceId, Box<crate::gamepad::NativeGamepadBackend>)>,
        platform_services: Option<Box<crate::services::PlatformServices>>,
        #[cfg(target_os = "macos")]
        macos_menus: Option<crate::services::MacOsMenus>,
        pointer_lock: window::PointerLock,
        monitor_work_areas: docking::native_dock::MonitorWorkAreas,
        modal_lock_window_id: Option<HostWindowId>,
        modal_shortcut_lock: Option<driver::ModalInputLock>,
        modal_focus_owner: Option<(HostWindowId, bool)>,
        documents: Vec<ActiveDocumentPane>, next_close: u64,
        // Previously presented tabs retain their owner while hidden.
        tab_owners: HashMap<SurfaceId, HostWindowId>,
        deferred_pane_close: HashMap<u64, PaneClose>,
        clipboard: ClipboardService,
        #[cfg(target_os = "linux")]
        x11: files::X11,
        #[cfg(feature = "backend-wgpu")]
        gpu_wake: Option<crate::surface::DeviceWakeSubscription>,
        #[cfg(feature = "backend-wgpu")]
        gpu_warmup: Option<Box<gpu::GpuWarmup>>,
        #[cfg(feature = "backend-wgpu")]
        display_handle: Option<winit::event_loop::OwnedDisplayHandle>,
        #[cfg(feature = "backend-wgpu")]
        pipeline_cache_factory: Option<Box<gpu::PipelineCacheFactory>>,
        #[cfg(feature = "backend-wgpu")]
        resume_warmup: bool,
        rendering: crate::surface::SurfaceRuntime,
        on_action: Option<crate::app_host::ActionHandler>,
        builtin_materials: Option<crate::liquid_glass::LiquidGlassBackdropConfig>,
        profiler: Option<Box<dyn fret_render::ProfilerSink>>,
        texture_wake_revision: u64,
        #[cfg(feature = "backend-cpu")]
        cpu_display: Option<Arc<softbuffer::Context<winit::event_loop::OwnedDisplayHandle>>>,
        proxy: Option<HostEventProxy>, events: Option<HostEventReceiver>,
        next_window: u64, fatal: Option<HostError>,
        shutdown_deadline: Option<std::time::Instant>, exiting: bool,
        deferred_close: HashMap<HostWindowId, ClosePlan>, exit_pending: Option<Vec<ExitClose>>,
        closing_surfaces: HashMap<SurfaceId, HostWindowId>,
        overlay_modal_return_surface: Option<SurfaceId>,
        overlay_menus: Vec<popup_bridge::OverlayMenuState>,
        parked_overlay_menu_roots: HashMap<SurfaceId, NodeId>,
        #[cfg(feature = "backend-cpu")]
        capture_mismatched_layouts: HashMap<SurfaceId, (fret_core::TreeId, u64, [f32; 2])>,
        #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
        headless_clock: Option<std::time::Instant>,
        menu_popup_epoch: u64,
    }
}

impl std::fmt::Debug for HostSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostSession")
            .field("surfaces", &self.surfaces.keys())
            .field("windows", &self.windows.keys())
            .finish_non_exhaustive()
    }
}

// Retain each surface independently so the session can move and grow its registry cheaply.
type Surfaces = HashMap<SurfaceId, (Box<HostedSurface>, KeepLifecycle)>;

impl HostSession {
    /// Opt this session into the global AppKit menu. Install the returned provider
    /// on the window's menu bridge before `run`. Rebinding retires its old provider.
    #[cfg(target_os = "macos")]
    pub fn macos_menu_provider(
        &mut self,
        window: HostWindowId,
    ) -> crate::services::MacOsMenuProvider {
        self.macos_menus.get_or_insert_default().provider(window)
    }

    /// Attaches application-supplied platform providers to this session.
    #[must_use]
    pub fn with_platform_services(mut self, services: crate::services::PlatformServices) -> Self {
        self.platform_services = Some(Box::new(services));
        self
    }

    /// Access attached services from an embedding event loop.
    pub fn platform_services(&mut self) -> Option<&mut crate::services::PlatformServices> {
        self.platform_services.as_deref_mut()
    }

    /// Takes the providers attached to this session for application-owned startup wiring.
    pub fn take_platform_services(&mut self) -> Option<crate::services::PlatformServices> {
        self.platform_services.take().map(|services| *services)
    }

    /// Polls the supplied backend in the native event loop. Input follows the chosen
    /// surface between windows and pauses while it is inactive or its window loses focus.
    /// Use [crate::gamepad::NativeGamepadBackend::with_source] for engine-owned devices.
    #[must_use]
    pub fn with_gamepad_backend(
        mut self,
        surface: SurfaceId,
        backend: crate::gamepad::NativeGamepadBackend,
    ) -> Self {
        self.gamepads = Some((surface, Box::new(backend)));
        self
    }

    /// Installs a synchronous frame profiler. Passing None disables profiling.
    /// GPU texture synchronization and render-pass preparation each report Prepare.
    /// Sum both scopes for the frame's total preparation time.
    pub fn set_profiler(&mut self, profiler: Option<Box<dyn fret_render::ProfilerSink>>) {
        self.profiler = profiler;
    }

    /// Disables profiling and returns the previous sink.
    pub fn take_profiler(&mut self) -> Option<Box<dyn fret_render::ProfilerSink>> {
        self.profiler.take()
    }

    /// Allocates a close request for this session's native or offscreen driver.
    #[doc(hidden)]
    pub fn plan_close(&mut self, window: HostWindowId, surfaces: Vec<SurfaceId>) -> ClosePlan {
        self.next_close += 1;
        ClosePlan {
            window,
            generation: self.next_close,
            surfaces,
        }
    }

    fn surface_is_closing(&self, surface: SurfaceId) -> bool {
        self.closing_surfaces.contains_key(&surface)
            || self
                .dock
                .as_ref()
                .is_some_and(|dock| dock.closing.contains(&surface))
    }

    pub(super) fn surface_is_reserved_for_presentation(&self, surface: SurfaceId) -> bool {
        self.surface_is_closing(surface)
            || self.window_for_surface(surface).is_some()
            || self
                .dock
                .as_ref()
                .is_some_and(|dock| dock.reserves_chrome_surface(surface))
    }

    fn check_surface_admission(&self, surface: SurfaceId) -> Result<(), HostError> {
        if self.exiting
            || self
                .exit_pending
                .as_ref()
                .is_some_and(|pending| !pending.iter().any(|close| close.covers(surface)))
        {
            return Err(HostError::SessionClosing);
        }
        if self.surface_is_closing(surface) {
            return Err(HostError::SurfaceAlreadyPresented(surface));
        }
        Ok(())
    }

    fn restore_surface(
        &mut self,
        app: &mut impl HostApp,
        surface: SurfaceId,
    ) -> Result<(), HostError> {
        use std::collections::hash_map::Entry;
        self.check_surface_admission(surface)?;
        if let Entry::Vacant(entry) = self.surfaces.entry(surface) {
            // A deferred close plan covers the original instance of this ID.
            if self.exit_pending.is_some() {
                return Err(HostError::SessionClosing);
            }
            let mut ui = app
                .restore_tab(surface)
                .ok_or(HostError::MissingSurface(surface))?;
            if let Some(shared) = &self.shared_store {
                ui.shared_store = Some(shared.clone());
                ui.store.set_fallback(Some(shared));
            }
            if let Some(proxy) = &self.proxy {
                ui.connect_event_proxy(proxy, surface);
            }
            entry.insert((Box::new(ui), KeepLifecycle::Destroy));
        }
        Ok(())
    }

    fn gpu_is_lost(&self) -> bool {
        #[cfg(feature = "backend-wgpu")]
        return self.lost_gpu().is_some();
        #[cfg(not(feature = "backend-wgpu"))]
        false
    }

    fn max_surface_extent(&self) -> Option<u32> {
        #[cfg(feature = "backend-wgpu")]
        return self
            .rendering
            .gpu
            .as_ref()
            .filter(|gpu| !gpu.errors.is_lost())
            .map(|gpu| gpu.device.limits().max_texture_dimension_2d);
        #[cfg(not(feature = "backend-wgpu"))]
        None
    }

    #[doc(hidden)]
    pub fn prepare_show(
        &mut self,
        app: &mut impl HostApp,
        surface: SurfaceId,
    ) -> Result<Option<HostWindowId>, HostError> {
        self.check_surface_admission(surface)?;
        if let Some(window) = self.window_for_surface(surface)
            && window != HostWindowId::PRIMARY
        {
            return Ok(Some(window));
        }
        self.restore_surface(app, surface)?;
        let newly_revealed = self.dock.as_ref().map_or_else(
            || self.window_for_surface(surface).is_none(),
            |dock| dock.placement(surface).is_none(),
        );
        if let Some((ui, _)) = self.surfaces.get_mut(&surface) {
            if newly_revealed {
                ui.tree.mark_surface_reveal_snap(ui.root);
            }
            app.prepare_surface(surface, ui);
        }
        if let Some(dock) = &mut self.dock {
            dock.show(surface)?;
        }
        Ok(None)
    }

    /// Borrows a registered surface, including one that is not currently presented.
    pub fn surface(&self, surface: SurfaceId) -> Option<&HostedSurface> {
        self.surfaces.get(&surface).map(|(ui, _)| ui.as_ref())
    }

    /// Borrows a registered surface, including one that is not currently presented.
    pub fn surface_mut(&mut self, surface: SurfaceId) -> Option<&mut HostedSurface> {
        self.surfaces.get_mut(&surface).map(|(ui, _)| ui.as_mut())
    }

    /// Returns the committed window-level overlay portal surface for the primary dock, if any.
    pub fn overlay_surface(&self) -> Option<SurfaceId> {
        self.dock
            .as_ref()?
            .presented
            .as_ref()?
            .surface
            .overlay_surface()
    }

    /// Resolves a node's clipped bounds into logical window coordinates, accounting for
    /// window chrome bars and dock pane placements on the owning window.
    pub fn surface_node_window_rect(
        &self,
        window: HostWindowId,
        surface: SurfaceId,
        node: NodeId,
    ) -> Option<fret_render::Rect> {
        let (ui, _) = self.surfaces.get(&surface)?;
        let mut rect = popup::anchor_bounds(ui, node)?;
        if window == HostWindowId::PRIMARY
            && let Some(dock) = &self.dock
        {
            if let Some(pane) = dock.placement(surface) {
                #[cfg(feature = "backend-cpu")]
                if let Some(&(tree_id, revision, captured_size)) =
                    self.capture_mismatched_layouts.get(&surface)
                    && ui.tree.id() == tree_id
                    && ui.tree.settled_layout_revision() == revision
                    && ((captured_size[0] - pane.layout_bounds().width).abs() > 0.5
                        || (captured_size[1] - pane.layout_bounds().height).abs() > 0.5)
                {
                    return None;
                }
                rect = rect.translated([pane.layout_bounds().x, pane.layout_bounds().y]);
                return rect.intersection(pane.clip());
            }
            if dock.presented.is_some() {
                return None;
            }
            if let Some(native) = self.windows.get(&window) {
                if native.retiring || native.active != Some(surface) {
                    return None;
                }
                if let Some(pane) = native.pane_placement {
                    rect = rect.translated([pane.layout_bounds().x, pane.layout_bounds().y]);
                    return rect.intersection(pane.clip());
                }
            }
            return Some(rect);
        }
        if let Some(native) = self.windows.get(&window) {
            if native.retiring || native.active != Some(surface) {
                return None;
            }
            if let Some(pane) = native.pane_placement {
                rect = rect.translated([pane.layout_bounds().x, pane.layout_bounds().y]);
                return rect.intersection(pane.clip());
            }
            return Some(rect);
        }
        (window == HostWindowId::PRIMARY).then_some(rect)
    }

    /// Solves and commits primary dock and chrome slot placements for headless
    /// window-space geometry queries and overlay anchoring without opening a native window.
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub fn present_dock_layout(
        &mut self,
        app: &impl HostApp,
        coordinates: SurfaceCoordinates,
    ) -> Result<(), HostError> {
        let mapping = coordinates.mapping();
        let dock = self.dock.as_mut().ok_or(HostError::Dock)?;
        let solved = dock
            .prepare(app, &mut self.text, mapping.logical_size(), mapping.scale())
            .inspect_err(|_| dock.titles.clear(&mut self.text))?;
        dock.admit_presentation(&solved)?;
        dock.commit_presentation(solved, mapping);
        Ok(())
    }

    /// Returns the most recently active committed document, excluding utility surfaces.
    pub fn active_document_context(&self) -> Option<ActiveDocumentPane> {
        self.documents.iter().rev().copied().find(|document| {
            self.windows.get(&document.window).is_some_and(|window| {
                !window.retiring
                    && if document.window == HostWindowId::PRIMARY && self.dock.is_some() {
                        self.dock
                            .as_ref()
                            .is_some_and(|dock| dock.placement(document.surface).is_some())
                    } else {
                        window.active == Some(document.surface)
                    }
            })
        })
    }

    /// Accesses the shared clipboard before handing the session to the native event loop.
    pub fn clipboard(&mut self) -> &mut ClipboardService {
        &mut self.clipboard
    }

    /// Registers fonts and configures shaping for every surface in this session.
    pub fn text_cache_mut(&mut self) -> &mut TextLayoutCache {
        &mut self.text
    }

    accessors! {
        /// Create a session with the default font policy and a primary surface.
        pub fn new(config: HostConfig, primary: impl Into<Box<HostedSurface>>) -> Self =
            Self::new_with_fonts(config, primary, FontPolicy::default());
        pub(crate) fn new_with_fonts(config: HostConfig, primary: impl Into<Box<HostedSurface>>, policy: FontPolicy) -> Self =
            Self::with_instance(config, primary, policy, None, #[cfg(feature = "backend-wgpu")] GpuOwnership::default());
        /// Starts the window host on an application-owned GPU. Recovery takes its replacement from
        /// [`HostApp::recover_shared_gpu`] and requires the original device features and limits.
        #[cfg(feature = "backend-wgpu")]
        pub fn with_gpu(config: HostConfig, primary: impl Into<Box<HostedSurface>>, gpu: SharedGpuConfig) -> Result<Self, HostError> = {
            Self::with_gpu_and_fonts(config, primary, gpu, FontPolicy::default())
        };
        /// Create a session with application-owned GPU resources and a font policy.
        #[cfg(feature = "backend-wgpu")]
        pub fn with_gpu_and_fonts(config: HostConfig, primary: impl Into<Box<HostedSurface>>, gpu: SharedGpuConfig, fonts: FontPolicy) -> Result<Self, HostError> =
            Self::from_app(config, primary.into(), fonts, None, Some(gpu));
        pub(crate) fn from_app(
            config: HostConfig,
            primary: Box<HostedSurface>,
            policy: FontPolicy,
            text: Option<Box<TextLayoutCache>>,
            #[cfg(feature = "backend-wgpu")] gpu: Option<SharedGpuConfig>,
        ) -> Result<Self, HostError> = {
            #[cfg(feature = "backend-wgpu")]
            let ownership = if let Some(gpu) = gpu {
                if config.backend == HostBackend::Cpu {
                    return Err(HostError::CpuWithSharedGpu);
                }
                GpuOwnership::external(gpu)?
            } else {
                GpuOwnership::default()
            };
            Ok(Self::with_instance(config, primary, policy, text, #[cfg(feature = "backend-wgpu")] ownership))
        };
        fn with_instance(config: HostConfig, primary: impl Into<Box<HostedSurface>>, policy: FontPolicy,
            text: Option<Box<TextLayoutCache>>,
            #[cfg(feature = "backend-wgpu")] gpu_ownership: GpuOwnership,
        ) -> Self = {
            let primary = primary.into();
            let startup = StartupTrace::from_env(std::env::var_os("FRET_STARTUP_TRACE").as_deref());
            let text = fonts::SessionFonts::with_trace(policy, text, startup.as_ref());
            #[cfg(feature = "backend-wgpu")]
            let (rendering, gpu_warmup) = gpu::start_rendering(&config, gpu_ownership, startup.as_ref());
            #[cfg(not(feature = "backend-wgpu"))]
            let rendering = Default::default();
            Self {
                rendering,
                config, shared_store: None, surfaces: HashMap::from([(SurfaceId::ROOT, (primary, KeepLifecycle::Keep))]),
                #[cfg(feature = "external-driver")]
                external_driver: None,
                #[cfg(feature = "external-driver")]
                driver_denied_windows: HashMap::new(),
                #[cfg(feature = "external-driver")]
                headless_active: SurfaceId::ROOT,
                text,
                on_action: None, builtin_materials: None, texture_wake_revision: 0, profiler: None,
                #[cfg(target_os = "windows")]
                modal_redraw: ModalRedraw::default(),
                #[cfg(feature = "backend-wgpu")]
                spare_frame_stats: None,
                windows: HashMap::new(), native: HashMap::new(), dock: None, modal_lock_window_id: None, modal_shortcut_lock: None, modal_focus_owner: None,
                monitor_work_areas: Default::default(),
                drag: MouseDrag::default(), driver: SessionDriver { core: HostSessionDriver::default(), startup }, gamepads: None,
                platform_services: None,
                #[cfg(target_os = "macos")]
                macos_menus: None,
                pointer_lock: Default::default(),
                documents: Vec::new(), tab_owners: HashMap::new(), next_close: 0, deferred_pane_close: HashMap::new(),
                clipboard: ClipboardService::default(),
                #[cfg(target_os = "linux")]
                x11: files::X11::default(),
                #[cfg(feature = "backend-wgpu")]
                gpu_wake: None,
                #[cfg(feature = "backend-wgpu")]
                gpu_warmup,
                #[cfg(feature = "backend-wgpu")]
                display_handle: None,
                #[cfg(feature = "backend-wgpu")]
                pipeline_cache_factory: None,
                #[cfg(feature = "backend-wgpu")]
                resume_warmup: false,
                proxy: None,
                events: None,
                #[cfg(feature = "backend-cpu")]
                cpu_display: None,
                next_window: 2, fatal: None, shutdown_deadline: None, exiting: false,
                deferred_close: HashMap::new(), exit_pending: None, closing_surfaces: HashMap::new(),
                overlay_modal_return_surface: None,
                overlay_menus: Vec::new(),
                parked_overlay_menu_roots: HashMap::new(),
                #[cfg(feature = "backend-cpu")]
                capture_mismatched_layouts: HashMap::new(),
                #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
                headless_clock: None,
                menu_popup_epoch: 0,
            }
        };
        fn active_mut(&mut self, id: HostWindowId) -> Option<(&mut NativeWindow, SurfaceId, &mut HostedSurface, &mut TextLayoutCache)> = {
            let window = live_window(&mut self.windows, id)?;
            let (surface, ui) = window.active_surface(&mut self.surfaces)?;
            Some((window, surface, ui, &mut self.text))
        };
        /// Register a tab with its retention policy, returning false if the ID is in use.
        #[must_use]
        pub fn add_tab(&mut self, id: SurfaceId, ui: impl Into<Box<HostedSurface>>, lifecycle: KeepLifecycle) -> bool = {
            use std::collections::hash_map::Entry;
            let Entry::Vacant(entry) = self.surfaces.entry(id) else { return false; };
            let mut ui = ui.into();
            if let Some(shared) = &self.shared_store {
                ui.shared_store = Some(shared.clone());
                ui.store.set_fallback(Some(shared));
            }
            if let Some(proxy) = &self.proxy { ui.connect_event_proxy(proxy, id); }
            entry.insert((ui, lifecycle));
            true
        };
    }

    #[cfg(test)]
    pub(crate) const fn builtin_materials_config(
        &self,
    ) -> Option<crate::liquid_glass::LiquidGlassBackdropConfig> {
        self.builtin_materials
    }

    #[cfg(test)]
    pub(crate) fn has_profiler(&self) -> bool {
        self.profiler.is_some()
    }

    pub(crate) fn install_app_hooks(
        &mut self,
        driver: HostSessionDriver,
        on_action: Option<crate::app_host::ActionHandler>,
        builtin_materials: Option<crate::liquid_glass::LiquidGlassBackdropConfig>,
        #[cfg(feature = "backend-wgpu")] slots: crate::RenderSlots,
    ) {
        self.driver.core = driver;
        self.on_action = on_action;
        self.builtin_materials = builtin_materials;
        #[cfg(feature = "backend-wgpu")]
        {
            self.rendering.slots = slots;
        }
    }

    /// Attaches the same publisher to existing surfaces and subsequently registered tabs.
    pub fn set_shared_store(&mut self, publisher: Option<&fret_data::SharedReadStore>) {
        for (&id, (ui, _)) in &mut self.surfaces {
            ui.shared_store = publisher.cloned();
            ui.store.set_fallback(publisher);
            if let Some(proxy) = &self.proxy {
                proxy.wake_on_publication(&mut ui.store, id);
            }
        }
        self.shared_store = publisher.cloned();
        for window in self.windows.values_mut() {
            window.request_redraw();
        }
    }

    /// Access the session driver to configure host-side behavior.
    pub fn driver_mut(&mut self) -> &mut HostSessionDriver {
        &mut self.driver
    }

    /// Register an upload before starting the event loop. Action handlers can update it later.
    pub fn textures(&mut self) -> &mut crate::TextureUploads {
        &mut self.rendering.uploads
    }

    /// Access the GPU render slot registry.
    #[cfg(feature = "backend-wgpu")]
    pub fn render_slots(&mut self) -> &mut crate::RenderSlots {
        &mut self.rendering.slots
    }

    /// Start native event processing and dispatch callbacks until the session ends.
    pub fn run(mut self, app: impl HostApp + 'static) -> Result<(), HostError> {
        if let Some(backdrop) = self.builtin_materials.take() {
            self.run_inner(
                crate::app_host::BuiltinMaterialsHostApp::with_liquid_glass_backdrop(app, backdrop),
            )
        } else {
            self.run_inner(app)
        }
    }

    fn run_inner(mut self, mut app: impl HostApp + 'static) -> Result<(), HostError> {
        #[cfg(feature = "external-driver")]
        if self.external_driver.is_none() {
            self.configure_external_driver(None)?;
        }
        if self.config.backend == HostBackend::Cpu && !cfg!(feature = "backend-cpu") {
            return Err(HostError::CpuBackendDisabled);
        }
        if self.config.backend == HostBackend::Wgpu && !cfg!(feature = "backend-wgpu") {
            return Err(HostError::GpuBackendDisabled);
        }
        if !cfg!(any(feature = "backend-cpu", feature = "backend-wgpu")) {
            return Err(HostError::BackendUnavailable);
        }
        if let Some(services) = self.take_platform_services() {
            app.install_platform_services(services);
        }
        let events = EventLoop::new()?;
        #[cfg(feature = "backend-wgpu")]
        {
            self.display_handle = Some(events.owned_display_handle());
        }
        let (proxy, receiver) = HostEventProxy::channel(events.create_proxy());
        #[cfg(target_os = "windows")]
        self.modal_redraw.set_wake(proxy.wake.clone());
        self.proxy = Some(proxy.clone());
        self.events = Some(receiver);
        #[cfg(target_os = "linux")]
        self.x11.connect();
        for (&id, (ui, _)) in &mut self.surfaces {
            ui.connect_event_proxy(&proxy, id);
        }
        #[cfg(feature = "external-driver")]
        let external = self
            .external_driver
            .take()
            .map(|config| automation::ExternalDriverRuntime::start_live(config, proxy.clone()))
            .transpose()?;
        #[cfg(feature = "external-driver")]
        if let Some(runtime) = &external {
            app.external_driver_ready(runtime.report())?;
        }
        app.ready(proxy);
        let handler = Driver::new(self, app);
        #[cfg(feature = "external-driver")]
        let handler = handler.with_external_driver(external);
        #[cfg(target_os = "ios")]
        return events.run_app(Box::new(handler)).map_err(Into::into);
        #[cfg(not(target_os = "ios"))]
        {
            let mut events = events;
            let Some(on_demand) = events.run_on_demand_ext() else {
                return events.run_app(Box::new(handler)).map_err(Into::into);
            };
            let mut handler = handler;
            let result = on_demand.run_app_on_demand(&mut handler);
            #[cfg(feature = "external-driver")]
            handler.detach_external_driver();
            result?;
            handler.session.fatal.map_or(Ok(()), Err)
        }
    }
}

#[test]
fn numeric_relative_accessibility_actions_ignore_stale_numeric_proposals() {
    use fret_core::semantics::SemanticsActions as A;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            fret_data::parse_blueprint(
                r#"@fret(1)
export component Main() {
    col {
        drag_number &number(default_value: 10.0, min: 0, max: 100, step: 1, w: 160px, h: 32px) {
            text_input &editor(w: 160px, h: 32px) @wire(headless::DragNumber::Input) as part input
        }
        rating &rating(default_value: 10.0, count: 20, w: 160px, h: 32px) {
            row @wire(headless::Rating::Item) as part item
        }
        slider &range(default_value: 10.0, min: 0, max: 100, step: 1, w: 160px, h: 32px) {
            row @wire(headless::Slider::Track) as part track
            row &thumb @wire(headless::Slider::Thumb) as part thumb
        }
    }
}
"#,
            )
            .unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let mut ui = HostedSurface::new(tree, store, controls, mount.root());
    ui.layout(
        UiSurface::ScreenOverlay {
            width: 200.,
            height: 100.,
            scale_factor: 1.,
        },
        &mut TextLayoutCache::new(),
    )
    .unwrap();
    for (name, part) in [
        ("range", "thumb"),
        ("number", "editor"),
        ("rating", "rating"),
    ] {
        let node = mount.named_node(name).unwrap();
        let control = ui.controls.control(node).unwrap();
        let target = [node, mount.named_node(part).unwrap()]
            .into_iter()
            .find(|&id| ui.tree.semantic_action_allowed(ui.root, id, A::INCREMENT))
            .unwrap();
        for (action, proposal, expected) in [
            (A::INCREMENT, 80., 11.),
            (A::DECREMENT, 80., 10.),
            (A::SET_VALUE, 35., if name == "rating" { 20. } else { 35. }),
        ] {
            assert!(ui.run_semantic_action(SemanticActionRequest::from_parts(
                target,
                action,
                ui.tree.semantics_id(target),
                Some(proposal)
            )));
            assert_eq!(
                ui.controls
                    .state(control)
                    .unwrap()
                    .accepted_value()
                    .as_f64(),
                Some(expected)
            );
        }
    }
}

#[cfg(test)]
mod host_event_tests {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    use winit::event_loop::EventLoopProxyProvider;

    use super::*;

    #[derive(Debug, Default)]
    struct Wakeups(AtomicUsize);

    impl EventLoopProxyProvider for Wakeups {
        fn wake_up(&self) {
            self.0.fetch_add(1, Relaxed);
        }
    }

    fn channel() -> (HostEventProxy, HostEventReceiver, Arc<Wakeups>) {
        let wakeups = Arc::new(Wakeups::default());
        let (sender, receiver) = HostEventProxy::channel(EventLoopProxy::new(wakeups.clone()));
        (sender, receiver, wakeups)
    }

    #[test]
    fn background_publications_wake_once_per_pending_interval() {
        let (proxy, receiver, wakeups) = channel();
        let publisher = fret_data::SharedReadStore::new();
        let mut store = fret_data::DataStore::with_fallback(&publisher);
        let path = store.path("label");
        proxy.wake_on_publication(&mut store, SurfaceId::ROOT);
        for i in 1..=2 {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    assert!(publisher.set("label", fret_data::UiValue::I64(-i)));
                    assert!(publisher.set("label", fret_data::UiValue::I64(i)));
                });
            });
            assert_eq!(wakeups.0.load(Relaxed), i as usize);
            assert_eq!(store.sync_fallback(), 1);
            assert_eq!(store.get(path), Some(&fret_data::UiValue::I64(i)));
            let delivered: Vec<_> = receiver.try_iter().collect();
            assert!(
                matches!(delivered.as_slice(),[HostEvent::Commands(commands)] if matches!(commands.as_slice(),[HostCommand::Redraw(SurfaceId::ROOT)]))
            );
        }
    }

    #[test]
    fn redraw_bursts_keep_one_pending_command_per_surface() {
        let (sender, receiver, wakeups) = channel();
        for _ in 0..10_000 {
            sender
                .send_event(HostEvent::Commands(vec![HostCommand::Redraw(
                    SurfaceId::ROOT,
                )]))
                .unwrap();
        }
        let second = SurfaceId(2);
        let burst = (0..10_000).map(|_| HostCommand::Redraw(second)).collect();
        sender.send_event(HostEvent::Commands(burst)).unwrap();
        assert_eq!(wakeups.0.load(Relaxed), 1);
        let queued: Vec<_> = receiver.try_iter().collect();
        let [HostEvent::Commands(first), HostEvent::Commands(last)] = queued.as_slice() else {
            panic!("unexpected queued events: {queued:?}");
        };
        assert!(matches!(
            first.as_slice(),
            [HostCommand::Redraw(SurfaceId::ROOT)]
        ));
        assert!(matches!(last.as_slice(), [HostCommand::Redraw(surface)] if *surface == second));
        assert!(last.capacity() <= 2);
        sender
            .send_event(HostEvent::Commands(vec![HostCommand::Redraw(second)]))
            .unwrap();
        assert!(receiver.try_recv().is_ok());
        assert_eq!(wakeups.0.load(Relaxed), 2);
        drop(receiver);
        assert!(
            sender
                .send_event(HostEvent::GpuDrained(HostWindowId::PRIMARY))
                .is_err()
        );
    }

    #[test]
    fn redraws_on_both_sides_of_a_snapshot_survive_the_drain_boundary() {
        let (sender, mut receiver, _) = channel();
        let budget = driver::HOST_EVENT_BUDGET;
        let surface = SurfaceId::ROOT;
        let mut commands = vec![HostCommand::Redraw(surface)];
        commands.extend((1..budget).map(|index| HostCommand::SetTitle {
            window: HostWindowId::PRIMARY,
            title: index.to_string(),
        }));
        commands.extend([HostCommand::SnapshotBlackbox, HostCommand::Redraw(surface)]);
        sender.send_event(HostEvent::Commands(commands)).unwrap();

        let mut delivered = Vec::new();
        receiver.drain(budget, |event| delivered.push(event));
        assert!(
            matches!(delivered.as_slice(), [HostEvent::Commands(commands)]
            if commands.len() == budget
            && matches!(commands[0], HostCommand::Redraw(id) if id == surface)
            && commands[1..].iter().all(|command| matches!(command, HostCommand::SetTitle { .. })))
        );
        assert!(receiver.finish_tick());

        // Dequeuing the first redraw must leave the later epoch's pending flag set.
        sender
            .send_event(HostEvent::Commands(vec![HostCommand::Redraw(surface)]))
            .unwrap();
        delivered.clear();
        assert!(receiver.start_tick());
        receiver.drain(budget, |event| delivered.push(event));
        assert!(
            matches!(delivered.as_slice(), [HostEvent::Commands(commands)]
            if matches!(commands.as_slice(), [HostCommand::SnapshotBlackbox, HostCommand::Redraw(id)] if *id == surface))
        );
        assert!(!receiver.finish_tick());
    }

    #[test]
    fn proxy_debug_is_opaque_even_with_queued_text() {
        let (proxy, _receiver, _) = channel();
        let title = "host-title-test-marker";
        let value = "accessibility-value-test-marker";
        proxy
            .send_event(HostEvent::Commands(vec![HostCommand::SetTitle {
                window: HostWindowId::PRIMARY,
                title: title.into(),
            }]))
            .unwrap();
        proxy
            .send_event(HostEvent::Accessibility {
                window_id: WindowId::from_raw(42),
                event: AccessEvent::ActionRequested(accesskit::ActionRequest {
                    action: accesskit::Action::SetValue,
                    target_tree: TreeId::ROOT,
                    target_node: accesskit::NodeId(1),
                    data: Some(accesskit::ActionData::Value(value.into())),
                }),
            })
            .unwrap();
        let debug = format!("{proxy:?}");
        assert!(!debug.contains(title));
        assert!(!debug.contains(value));
        assert_eq!(debug, "HostEventProxy { .. }");
    }

    #[test]
    fn drain_splits_large_batches_and_preserves_close_and_accessibility_order() {
        let (sender, mut receiver, wakeups) = channel();
        let budget = driver::HOST_EVENT_BUDGET;
        let commands = (0..budget + 1)
            .map(|index| HostCommand::SetTitle {
                window: HostWindowId::PRIMARY,
                title: index.to_string(),
            })
            .collect();
        sender.send_event(HostEvent::Commands(commands)).unwrap();
        let window_id = WindowId::from_raw(42);
        sender
            .send_event(HostEvent::Accessibility {
                window_id,
                event: AccessEvent::InitialTreeRequested,
            })
            .unwrap();
        let plan = ClosePlan {
            window: HostWindowId::PRIMARY,
            generation: 42,
            surfaces: vec![SurfaceId::ROOT],
        };
        sender
            .send_event(HostEvent::ResolveClose {
                plan: plan.clone(),
                decision: CloseDecision::Allow,
            })
            .unwrap();
        sender
            .send_event(HostEvent::Accessibility {
                window_id,
                event: AccessEvent::AccessibilityDeactivated,
            })
            .unwrap();

        let mut delivered = Vec::new();
        receiver.drain(budget, |event| delivered.push(event));
        assert!(receiver.finish_tick());
        assert_eq!(wakeups.0.load(Relaxed), 4);
        let [HostEvent::Commands(commands)] = delivered.as_slice() else {
            panic!("unexpected first drain: {delivered:?}");
        };
        assert_eq!(commands.len(), budget);
        for (index, command) in commands.iter().enumerate() {
            assert!(
                matches!(command, HostCommand::SetTitle { title, .. } if *title == index.to_string())
            );
        }

        delivered.clear();
        assert!(receiver.start_tick());
        receiver.drain(budget, |event| delivered.push(event));
        assert!(matches!(delivered.as_slice(), [
            HostEvent::Commands(last),
            HostEvent::Accessibility { window_id: first, event: AccessEvent::InitialTreeRequested },
            HostEvent::ResolveClose { plan: received, decision: CloseDecision::Allow },
            HostEvent::Accessibility { window_id: second, event: AccessEvent::AccessibilityDeactivated },
        ] if *received == plan && *first == window_id && *second == window_id
            && matches!(last.as_slice(), [HostCommand::SetTitle { title, .. }] if *title == budget.to_string())));
        assert!(receiver.try_recv().is_err());
        assert!(!receiver.finish_tick());
        assert_eq!(wakeups.0.load(Relaxed), 4);
    }

    #[test]
    fn drain_yields_when_delivery_keeps_queueing_work() {
        let (sender, mut receiver, wakeups) = channel();
        let redraw = || HostEvent::Commands(vec![HostCommand::Redraw(SurfaceId::ROOT)]);
        sender.send_event(redraw()).unwrap();
        let mut handled = 0;
        receiver.drain(8, |_| {
            handled += 1;
            sender.send_event(redraw()).unwrap();
        });
        assert_eq!(handled, 8);
        receiver.drain(8, |_| panic!("second drain in the same event-loop tick"));
        assert!(receiver.finish_tick());
        assert!(receiver.start_tick());
        receiver.drain(8, |_| handled += 1);
        assert_eq!(handled, 9);
        assert!(!receiver.finish_tick());
        assert_eq!(wakeups.0.load(Relaxed), 1);
        sender.send_event(redraw()).unwrap();
        assert_eq!(wakeups.0.load(Relaxed), 2);
    }

    #[test]
    fn host_config_with_pixel_canvas_configures_integer_crisp_pixel_defaults() {
        let cfg = HostConfig::new("Retro", 1280, 720).with_pixel_canvas([320, 180]);
        assert_eq!(cfg.width, 1280);
        assert_eq!(cfg.height, 720);
        assert_eq!(
            cfg.ui_scale_policy,
            fret_core::UiScalePolicy::ContainAspect {
                reference: [320.0, 180.0],
            }
        );
        assert_eq!(cfg.ui_scale_snap, fret_core::UiScaleSnap::Integer);
        assert!(cfg.crisp_edges);
        assert_eq!(
            cfg.text_render_mode,
            fret_render::TextRenderMode::PixelCrisp {
                base_ppem: 0,
                world_aa: false,
            }
        );
    }

    #[cfg(feature = "backend-cpu")]
    #[test]
    fn dock_capture_applies_host_config_before_before_cpu_frame_preserving_overrides() {
        use crate::session::{HostApp, HostSession, HostedSurface, SurfaceCoordinates};
        use crate::{FrameRequests, SurfaceId};
        use fret_core::text::TextLayoutCache;
        use fret_data::frame::SurfaceFrameInput;
        use fret_render::TextRenderMode;

        struct OverrideApp {
            saw_host_crisp: bool,
            saw_host_mode: Option<TextRenderMode>,
        }

        impl HostApp for OverrideApp {
            fn before_cpu_frame(
                &mut self,
                _id: SurfaceId,
                _ui: &mut HostedSurface,
                cpu: &mut SharedCpuContext,
                _input: SurfaceFrameInput,
                _text: &mut TextLayoutCache,
            ) -> FrameRequests {
                self.saw_host_crisp = cpu.renderer.crisp_edges();
                self.saw_host_mode = Some(cpu.renderer.glyph_cache_mut().text_render_mode());
                // App overrides both defaults inside before_cpu_frame.
                cpu.renderer.set_crisp_edges(false);
                cpu.renderer
                    .glyph_cache_mut()
                    .set_text_render_mode(TextRenderMode::Sdf);
                FrameRequests::default()
            }
        }

        let config = HostConfig::new("DockOverride", 320, 200).with_pixel_canvas([320, 200]);
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, fret_core::NodeStyle::default());
        let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut session = HostSession::new(config, ui);
        let item = ItemId::try_new(SurfaceId::ROOT.0).unwrap();
        session
            .set_dockspace(DockLayout::single(DockNode::tabs([item])))
            .expect("dock setup");

        let mut app = OverrideApp {
            saw_host_crisp: false,
            saw_host_mode: None,
        };
        let coords = SurfaceCoordinates::new([320, 200], 1.0, 1.0);
        let composite = session
            .capture_dock_composite(&mut app, coords)
            .expect("dock capture should succeed");
        assert_eq!(composite.size(), [320, 200]);
        assert!(
            app.saw_host_crisp,
            "HostConfig.crisp_edges must be applied before before_cpu_frame"
        );
        assert_eq!(
            app.saw_host_mode,
            Some(TextRenderMode::PixelCrisp {
                base_ppem: 0,
                world_aa: false,
            }),
            "HostConfig.text_render_mode must be applied before before_cpu_frame"
        );
        let cpu = session.rendering.cpu.as_mut().expect("cpu context");
        assert!(
            !cpu.renderer.crisp_edges(),
            "before_cpu_frame crisp_edges override must not be clobbered after callback"
        );
        assert_eq!(
            cpu.renderer.glyph_cache_mut().text_render_mode(),
            TextRenderMode::Sdf,
            "before_cpu_frame text_render_mode override must not be clobbered after callback"
        );
    }
}
