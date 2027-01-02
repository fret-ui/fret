//! Optional native windowing, accessibility, docking, and file-watched asset reload for Fret.
//!
//! Browser focus listeners use [`browser::AriaProjector::focus_reconciliation`] to ignore
//! focus events echoed while the projector applies a focus change.
//!
//! ```compile_fail,E0624
//! let projector = fret_host::browser::AriaProjector::default();
//! let _ = projector.is_reconciling_focus();
//! ```
#![warn(missing_docs)]
#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
mod app_host;
#[cfg(not(target_arch = "wasm32"))]
pub mod bundle_assets;
#[cfg(not(target_arch = "wasm32"))]
mod live_mount;
#[cfg(not(target_arch = "wasm32"))]
pub use live_mount::LiveMount;
#[cfg(all(feature = "hot-reload", not(target_arch = "wasm32")))]
pub use live_mount::LiveMountError;
mod overlay_mux;
pub use overlay_mux::PaintOverlayMux;
pub mod browser;
#[cfg(feature = "backend-cpu")]
mod cpu;
#[cfg(all(feature = "devtools", not(target_arch = "wasm32")))]
pub mod devtools_skin;
pub mod liquid_glass;
#[cfg(all(feature = "devtools", not(target_arch = "wasm32")))]
impl std::fmt::Debug for devtools_skin::DiagnosticOverlay<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiagnosticOverlay").finish_non_exhaustive()
    }
}

pub use fret_driver::driver_core;
#[cfg(not(target_arch = "wasm32"))]
pub mod gamepad;
pub mod hot_reload;
pub mod services;
#[cfg(not(target_arch = "wasm32"))]
pub mod text_surface;
#[cfg(not(target_arch = "wasm32"))]
pub use text_surface::TextSurfaceHostBridge;
#[cfg(not(target_arch = "wasm32"))]
mod worker;
pub use services::{RemoteSelectionGate, RemoteSelectionTicket};
#[cfg(not(target_arch = "wasm32"))]
#[path = "shell/mod.rs"]
pub mod session;
pub use fret_driver::surface;
#[cfg(all(feature = "external-driver", not(target_arch = "wasm32")))]
pub use session::automation;
#[cfg(all(feature = "backend-wgpu", not(target_arch = "wasm32")))]
pub use surface::DisplayColor;

#[cfg(not(target_arch = "wasm32"))]
pub use app_host::{
    ActionCommands, ActionContext, ActionContextParts, AppHost, BuiltinMaterialsHostApp,
};
#[cfg(all(
    target_arch = "wasm32",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
pub use browser::{BrowserPresentError, BrowserPresenter};
#[cfg(not(target_arch = "wasm32"))]
pub use bundle_assets::{BundleAssetError, DecodedRgba8Image, EmbeddedImageRegistry};
#[cfg(feature = "backend-cpu")]
pub use cpu::{CpuPresentError, CpuPresenter};
pub use driver_core::{
    BlackboxFrame, DriverClockSample, HostSessionDriver, PlatformEffect, PlatformEffects,
    PresentGear,
};
pub use fret_a11y as a11y;
pub use liquid_glass::LiquidGlassBackdropConfig;
#[cfg(all(feature = "backend-wgpu", not(target_arch = "wasm32")))]
pub use liquid_glass::LiquidGlassTargetBinding;
#[cfg(not(target_arch = "wasm32"))]
pub use session::FontPolicy;
#[cfg(not(target_arch = "wasm32"))]
pub use session::{
    ActiveDocumentPane, ActiveMenuBarPopup, AnchoredMenuPopup, BuiltinTextTarget, ClipboardError,
    ClipboardImage, ClipboardOffer, ClipboardPayload, ClipboardService, CloseDecision, ClosePlan,
    CloseReason, ContinuousGrab, ContinuousGrabMode, CursorGrab, FrameRequests, Fullscreen,
    HostApp, HostCommand, HostConfig, HostEnvironment, HostError, HostEventProxy, HostSession,
    Icon, ImeOwner, ImePublication, LockOwner, MenuPopupBridge, MenuPopupFallback,
    MenuPopupPresentation, PaneScheduling, ResizeDirection, SurfaceRole, UiSurfaceRuntime,
    UserAttentionType, WindowChromeSlots, WindowLevel, gamepad_button_key,
};
#[cfg(not(target_arch = "wasm32"))]
pub use session::{
    ClientTitlebarConfig, LivePopoutTitlebar, PopoutHitTestRegistration, PopoutTitlebar,
    PopoutWindowState, TitlebarHitZone, TitlebarPlatform, TitlebarSafeInsets, TitlebarState,
    frameless_resize_direction, resize_direction_cursor,
};
#[cfg(all(feature = "backend-wgpu", not(target_arch = "wasm32")))]
pub use session::{DeviceErrorState, SharedGpuConfig, SharedGpuContext};
#[cfg(all(feature = "backend-cpu", not(target_arch = "wasm32")))]
pub use session::{DockCaptureLimits, DockComposite, SharedCpuContext};
#[cfg(not(target_arch = "wasm32"))]
pub use session::{DockHeaderActionVisual, DockTabDecoration};
#[cfg(all(feature = "backend-wgpu", not(target_arch = "wasm32")))]
pub use surface::{CompositorLayerPlacement, RenderSlotContext, RenderSlots, render_slot_id};
#[cfg(not(target_arch = "wasm32"))]
pub use surface::{TextureUploadError, TextureUploads};

pub use fret_driver::{HostWindowId, SurfaceId};

#[cfg(not(target_arch = "wasm32"))]
macro_rules! records {
    ($($item:item)*) => { $($item)* };
}

#[cfg(not(target_arch = "wasm32"))]
macro_rules! accessors {
    ($($(#[$attr:meta])* $vis:vis fn $name:ident($($arg:tt)*) -> $ret:ty = $body:expr;)*) => {
        $($(#[$attr])* $vis fn $name($($arg)*) -> $ret { $body })*
    };
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use accessors;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use records;

/// Selects how the host presents frames on desktop or in the browser.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum HostBackend {
    /// Select an enabled backend, preferring hardware WGPU when both are enabled.
    #[default]
    Auto,
    /// Use WGPU.
    Wgpu,
    /// Rasterize on the CPU (`IOSurface`, Win32 DIB, X11 SHM, `softbuffer`, or Canvas2D)
    /// using the `backend-cpu` feature.
    Cpu,
}
