//! Downstream API contracts checked by rustdoc and the API stability test.

#[cfg(feature = "compiler")]
/// Start from the owning crate's defaults when configuring CompileOptions.
///
/// ```
/// let _ = fret::compiler::CompileOptions::default();
/// use fret::compiler::{DependencySpec, WorkspaceManifest};
/// let mut workspace = WorkspaceManifest::default();
/// let shared = DependencySpec::from_path("widgets").unwrap().with_version("^1").unwrap();
/// workspace.dependencies.insert("widgets".into(), shared);
/// assert_eq!(workspace.dependencies["widgets"].path(), Some("widgets"));
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::compiler::CompileOptions { ..Default::default() };
/// ```
///
/// ```
/// let options = fret::compiler::FormatOptions::default().with_line_width(80);
/// assert_eq!(options.line_width, 80);
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::compiler::FormatOptions { ..Default::default() };
/// ```
mod compiler {}

#[cfg(feature = "core")]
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
/// ```
/// use fret::core::{behaviors::FocusScope, semantics::SemanticsNumeric};
/// let scope = FocusScope::default().with(|scope| scope.trap = true);
/// assert!(scope.trap);
/// let range = SemanticsNumeric::new(2., 0., 5., 1.).with_value(3.);
/// assert_eq!(range.value(), 3.);
/// fn owner(id: fret::core::OccupantId) -> fret::core::NodeId { id.node() }
/// let _ = owner;
/// ```
///
/// ```
/// use fret::core::input::{DragKindId, DropTarget, DropZones, InputDeviceId, PhysicalSequenceId,
///     PointerId, ScrollSourceId};
/// let target = DropTarget::new(DragKindId(7)).with_zones(DropZones::Vertical);
/// assert_eq!(target.accepts.as_slice(), &[DragKindId(7)]);
/// const SOURCE: ScrollSourceId = ScrollSourceId::new(
///     InputDeviceId(1), PointerId::Mouse, PhysicalSequenceId(2),
/// );
/// assert_eq!(SOURCE.sequence(), PhysicalSequenceId(2));
/// ```
///
/// ```compile_fail,E0616
/// fn read(source: fret::core::ScrollSourceId) { let _ = source.sequence; }
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::core::input::DropTarget { ..Default::default() };
/// ```
///
/// ```
/// use fret::core::{Direction, text::{ResolvedTextStyle, TextStyle}};
/// assert_eq!(ResolvedTextStyle::default(), TextStyle::default().resolve(Direction::Ltr, None, 16.));
/// ```
///
/// Downstream literals cannot assume a fixed set of configuration fields.
///
/// ```compile_fail,E0639
/// let _ = fret::core::behaviors::FocusScope { ..Default::default() };
/// ```
///
/// ```compile_fail,E0616
/// fn read(id: fret::core::OccupantId) { let _ = id.node; }
/// ```
///
/// ```compile_fail,E0451
/// let _ = fret::core::semantics::SemanticsNumeric { value: 1., min: 0., max: 2., step: 1. };
/// ```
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
mod core {}

#[cfg(any(
    feature = "host",
    feature = "host-cpu",
    feature = "host-wgpu",
    feature = "host-dev"
))]
/// Start from the owning crate's defaults when configuring HostConfig.
///
/// ```
/// let _ = fret::host::HostConfig::default();
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::host::HostConfig { ..Default::default() };
/// ```
mod host {}

#[cfg(feature = "loader")]
/// Start from the owning crate's defaults when configuring MountProfile.
///
/// ```
/// let _ = fret::loader::MountProfile::default();
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::loader::MountProfile { ..Default::default() };
/// ```
///
/// ```
/// let view = fret::loader::SafeBytes::new(&[1, 2]);
/// assert_eq!(view.u16_le(0), Some(513));
/// ```
///
/// ```compile_fail,E0603
/// let _ = fret::loader::SafeBytes(&[1, 2]);
/// ```
mod loader {}

#[cfg(feature = "render")]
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
///
/// ```
/// let scope = fret::render::FontScope::new(3, 5);
/// assert_eq!(scope.revision(), 5);
/// ```
///
/// ```compile_fail,E0616
/// fn replace(scope: &mut fret::render::FontScope) { scope.revision = 0; }
/// ```
mod render {}

#[cfg(feature = "wgpu")]
/// Start from the owning crate's defaults when configuring TextureSamplerDesc.
///
/// ```
/// let _ = fret::wgpu::TextureSamplerDesc::default();
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::wgpu::TextureSamplerDesc { ..Default::default() };
/// ```
mod wgpu {}

#[cfg(feature = "base")]
/// Downstream callers use the public construction and update methods.
///
/// ```
/// let issue = fret::base::WriteRejection::new("range".into(), "Out of range".into());
/// assert_eq!(issue.code(), "range");
/// ```
///
/// ```compile_fail,E0616
/// fn replace(issue: &mut fret::base::WriteRejection) { issue.code = "changed".into(); }
/// ```
mod base {}

#[cfg(feature = "devtools")]
/// Downstream callers use the public construction and update methods.
///
/// ```
/// let mut toggles = fret::devtools::OverlayToggles::default();
/// toggles.batches = true;
/// assert!(toggles.batches);
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::devtools::OverlayToggles { ..Default::default() };
/// ```
mod devtools {}

#[cfg(feature = "data")]
/// Schema tables can be assembled and read during constant evaluation.
///
/// ```
/// use fret::data::schema::{ControlMetadata, ControlPortSpec, PartId, PortKind, PortPhase, PropSpec};
/// const META: ControlMetadata = ControlMetadata::new().with_focus_owner(Some(PartId("input")));
/// const PORT: ControlPortSpec = ControlPortSpec::new(PortPhase::Value, "amount", PortKind::Number)
///     .with_default_prop(Some("initial")).with_request_action(Some("change"));
/// const PROPS: [PropSpec; 2] = PORT.value_and_default_properties().unwrap();
/// const DEFAULT_NAME: &str = PROPS[1].name();
/// assert_eq!(DEFAULT_NAME, "initial");
/// assert_eq!(META.focus_owner(), Some(PartId("input")));
/// assert_eq!(ControlMetadata::default(), ControlMetadata::EMPTY);
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::data::schema::ControlMetadata { ..Default::default() };
/// ```
///
/// ```compile_fail,E0616
/// fn read(spec: fret::data::schema::PartSpec) { let _ = spec.name; }
/// ```
///
/// ```compile_fail,E0616
/// fn read(field: fret::data::schema::FieldDescriptor) { let _ = field.kind; }
/// ```
///
/// ```compile_fail,E0616
/// fn read(manifest: fret::data::schema::EngineSchemaManifest) { let _ = manifest.tags; }
/// ```
mod data {}

#[cfg(feature = "data")]
/// Reflection tables, virtual windows and reload receipts can be built without literals.
///
/// ```
/// use fret::data::{FieldKind, FieldMeta, UiSchema, VectorChannel, reflect::{ChannelMeta, SmolStr}};
/// use fret::data::patch::{GpuAdmissionBudget, ReloadDecision, ReloadResources, VirtualRevision};
/// const CHANNEL: ChannelMeta = ChannelMeta::new(VectorChannel::X, "X");
/// const FIELD: FieldMeta = FieldMeta::new(SmolStr::new_static("x"), SmolStr::new_static(CHANNEL.label()), FieldKind::Bool).with_read_only(true);
/// const EMPTY: UiSchema = UiSchema::new(SmolStr::new_static("Point"), Vec::new());
/// let schema = EMPTY.with_fields(vec![FIELD]);
/// assert!(schema.fields()[0].read_only());
/// assert_eq!(VirtualRevision::new(1, 2).with_revision(3).revision(), 3);
/// let resources = ReloadResources::new(ReloadDecision::Preserve).with_capture(ReloadDecision::Remove);
/// assert_eq!(resources.capture(), ReloadDecision::Remove);
/// assert_eq!(resources.focus(), ReloadDecision::Preserve);
/// assert_eq!(GpuAdmissionBudget::default().isolated_layers, 0);
/// ```
///
/// ```compile_fail,E0616
/// fn change(meta: &mut fret::data::FieldMeta) { meta.read_only = false; }
/// ```
///
/// ```compile_fail,E0616
/// fn read(frame: fret::data::frame::SurfaceFrame<'_>) { let _ = frame.tree; }
/// ```
///
/// ```compile_fail,E0616
/// fn read(receipt: fret::data::patch::ReloadSurvivor) { let _ = receipt.resources; }
/// ```
///
/// ```compile_fail,E0451
/// let _ = fret::data::patch::VirtualRevision { generation: 1, revision: 2 };
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::data::patch::GpuAdmissionBudget { ..Default::default() };
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::data::expr::LocalizationProfile { ..Default::default() };
/// ```
///
/// ```
/// let _ = fret::data::blueprint::UiBlueprint::default();
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::data::blueprint::UiBlueprint { ..Default::default() };
/// ```
mod data_records {}

#[cfg(feature = "driver")]
/// The runtime remains extensible even without a GPU backend.
///
/// ```
/// let _ = fret::driver::surface::SurfaceRuntime::default();
/// ```
///
/// ```compile_fail,E0639
/// let _ = fret::driver::surface::SurfaceRuntime { ..Default::default() };
/// ```
mod driver {}

#[cfg(all(
    feature = "core",
    feature = "render",
    feature = "data",
    feature = "base",
    feature = "cpu"
))]
/// Embedded and software-rendered hosts import their frame loop through `fret::prelude`.
///
/// ```
/// use fret::core::{FrameClockSample, InputEvent, KeyCode, KeyStroke, Modifiers};
/// use fret::prelude::{
///     CpuPixelFormat, CpuTarget, CpuUiRenderer, DamageHistory, DamageRegion, FretBundle,
///     MountProfile, Rect, SurfaceEnvironment, SurfaceFrameInput, SurfaceFrameResult,
///     SurfaceMapping, UiScalePolicy, UiScaleSnap, UiSession, ViewportMetrics, scroll_pixels,
/// };
///
/// let _ = (
///     UiScalePolicy::ContainAspect { reference: [320.0, 180.0] },
///     UiScaleSnap::Integer,
///     MountProfile::default(),
///     DamageHistory::<2>::new(),
///     DamageRegion::EMPTY,
///     CpuPixelFormat::Xrgb8888,
///     CpuUiRenderer::new(),
///     UiSession::new(),
/// );
/// let mut xrgb = vec![0u32; 16 * 16];
/// let mut target = CpuTarget::from_xrgb32(&mut xrgb, 16, 16, 16, 1.0);
/// let exposed = scroll_pixels(&mut target, Rect::new(0.0, 0.0, 16.0, 16.0), [0, -4]).unwrap();
/// assert!(!exposed.is_empty());
/// let key_event = InputEvent::KeyDown {
///     stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
///     repeat: false,
/// };
/// let _clock = FrameClockSample {
///     frame_epoch: 1,
///     dt_seconds: 1.0 / 60.0,
///     monotonic_ns: 1_000_000,
/// };
/// let _ = (
///     key_event,
///     FretBundle::from_fretb,
///     SurfaceFrameInput::new,
///     SurfaceFrameInput::with_clock,
///     SurfaceFrameResult::damage,
///     SurfaceEnvironment::for_mapping,
///     SurfaceMapping::physical_content_rect,
///     ViewportMetrics::new,
/// );
/// ```
mod prelude_embedded {}
