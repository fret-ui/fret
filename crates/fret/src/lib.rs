//! Feature-gated re-exports of the Fret engine. See the [prelude] for common types.

#[cfg(feature = "a11y")]
pub use fret_a11y as a11y;
#[cfg(feature = "base")]
pub use fret_base as base;
#[cfg(feature = "canvas")]
pub use fret_canvas as canvas;
/// Start from the owning crate's defaults when configuring CompileOptions.
///
/// ```
/// let _ = fret::compiler::CompileOptions::default();
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::compiler::CompileOptions { ..Default::default() };
/// ```
#[cfg(feature = "compiler")]
pub use fret_compiler as compiler;
/// The public API exposes configuration defaults and read-only views.
///
/// ```
/// use fret::core::{CommandProjection, CommandProjectionBuffers, DispatchOptions,
///     KeymapBindingToken, KeymapOwnerId, NodeStyle, behaviors::{EditHistory, SaveTicket}};
/// let _ = (NodeStyle::default(), DispatchOptions::default(), KeymapOwnerId::new());
/// let _ = CommandProjectionBuffers::default();
/// let mut history = EditHistory::<u32>::default();
/// let ticket: SaveTicket = history.begin_save().unwrap();
/// assert_eq!(ticket.revision(), history.revision());
/// assert!(history.complete_save(ticket));
/// fn label(row: &CommandProjection) -> &str { row.label() }
/// fn retire(map: &mut fret::core::Keymap, token: KeymapBindingToken) { map.unbind(token); }
/// let _ = (label, retire);
/// ```
///
/// Downstream literals cannot assume a fixed set of configuration fields.
///
/// ```compile_fail,E0639
/// let _ = fret::core::NodeStyle { ..Default::default() };
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::core::DispatchOptions { ..Default::default() };
/// ```
///
/// ```compile_fail,E0451
/// let _ = fret::core::behaviors::SaveTicket { request_id: 1, revision: 0 };
/// ```
///
/// ```compile_fail,E0616
/// fn forge(t: &mut fret::core::behaviors::SaveTicket) { t.revision = 0; }
/// ```
///
/// ```compile_fail,E0423
/// let _ = fret::core::KeymapBindingToken(0);
/// ```
///
/// ```compile_fail,E0423
/// let _ = fret::core::KeymapOwnerId(0);
/// ```
///
/// ```compile_fail,E0616
/// fn read(row: &fret::core::CommandProjection) { let _ = &row.action; }
/// ```
///
/// ```compile_fail,E0616
/// fn read(buf: &fret::core::CommandProjectionBuffers) { let _ = &buf.rows; }
/// ```
#[cfg(feature = "core")]
pub use fret_core as core;
#[cfg(feature = "cpu")]
pub use fret_cpu as cpu;
#[cfg(feature = "data")]
pub use fret_data as data;
#[cfg(feature = "devtools")]
pub use fret_devtools as devtools;
#[cfg(feature = "driver")]
pub use fret_driver as driver;
/// Start from the owning crate's defaults when configuring HostConfig.
///
/// ```
/// let _ = fret::host::HostConfig::default();
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::host::HostConfig { ..Default::default() };
/// ```
#[cfg(feature = "host")]
pub use fret_host as host;
#[cfg(feature = "inspector")]
pub use fret_inspector as inspector;
/// Start from the owning crate's defaults when configuring MountProfile.
///
/// ```
/// let _ = fret::loader::MountProfile::default();
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::loader::MountProfile { ..Default::default() };
/// ```
#[cfg(feature = "loader")]
pub use fret_loader as loader;
/// Build decorations from defaults and keep a wildcard arm for future profiling events.
///
/// ```
/// use fret::render::{ProfileEvent, ProfileSpan, QuadDecoration};
/// let _ = QuadDecoration::default();
/// let event = ProfileEvent::Enter(ProfileSpan::Layout);
/// assert!(matches!(event, ProfileEvent::Enter(_)));
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::render::QuadDecoration { ..Default::default() };
/// ```
///
/// ```compile_fail,E0004
/// use fret::render::ProfileSpan::*;
/// fn visit(span: fret::render::ProfileSpan) {
///     match span { Flush | Layout | Extract | Prepare | Record | Custom(_) => {} }
/// }
/// ```
///
/// ```compile_fail,E0004
/// use fret::render::ProfileEvent::*;
/// fn visit(event: fret::render::ProfileEvent) {
///     match event { Enter(_) | Exit(_) => {} }
/// }
/// ```
#[cfg(feature = "render")]
pub use fret_render as render;
#[cfg(feature = "syntax")]
pub use fret_syntax as syntax;
/// Start from the owning crate's defaults when configuring TextureSamplerDesc.
///
/// ```
/// let _ = fret::wgpu::TextureSamplerDesc::default();
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::wgpu::TextureSamplerDesc { ..Default::default() };
/// ```
#[cfg(feature = "wgpu")]
pub use fret_wgpu as wgpu;

/// Common types from explicitly enabled modules.
pub mod prelude {
    #[cfg(feature = "base")]
    pub use fret_base::BaseRuntime;
    #[cfg(feature = "core")]
    pub use fret_core::{NodeId, SeatId, UiTree, UiValue};
    #[cfg(feature = "data")]
    pub use fret_data::DataStore;
    #[cfg(feature = "render")]
    pub use fret_render::{Color, DrawList, Rect, UiSurface};
    #[cfg(feature = "wgpu")]
    pub use fret_wgpu::WgpuUiRenderer;
}
