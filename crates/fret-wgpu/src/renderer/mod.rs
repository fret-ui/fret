//! Extract → Prepare → Render backend for caller-owned wgpu passes.

mod admission;
mod backdrop;
mod clip;
mod geometry;
mod indexed_paint;
mod instances;
mod layers;
mod pass_view;
mod pipeline;
mod prepare;
mod presentation;
mod primitive_shader;
mod quad_style;
mod record;
mod registry;
mod resources;
mod snap;
mod target;
mod texture_transaction;
mod uniforms;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use fret_render::glyph::DEFAULT_GLYPH_DISPLAY_TRANSFER;
use fret_render::{
    BatchBreakCounts, BlendMode, ColorTransfer, DrawListCacheKey, MaterialId, PaintPayloadCacheKey,
    TextureId, UiSurface,
};
use rustc_hash::FxHashMap;
use thiserror::Error;

mod warmup;
use crate::atlas::{GlyphAtlas, GlyphAtlasBudget, GlyphInkCache, GlyphPins};
use crate::batch::{
    BatchKey, Batcher, Bounds, DrawPipeline, HardwareScissor, PreparedOp, PreparedOp::Draw,
};
use crate::{DistanceFieldMode, SharedGlyphCache, StaticGlyphPageDesc, StaticPageHandle};
pub use warmup::{GlyphPrewarmBudget, GlyphPrewarmRequest, GlyphWarmupProgress};

use admission::SandboxPass;
pub use admission::{
    GpuAdmissionLimits, GpuAdmissionResource, RenderBudgetPreset, SandboxRenderQuota,
};
pub use backdrop::BackdropSource;
use backdrop::{BackdropDraw, BackdropPipelines, BackdropState};
use clip::ClipState;
pub use fret_render::{QUAD_BACKDROP_SHADER_PRELUDE, QUAD_SHADER_PRELUDE, glyph::GammaParams};
use indexed_paint::PaintBuffers;
pub(crate) use layers::bucket_extent;
use layers::{LayerGeometry, LayerState};
pub use layers::{LayerPrepass, LayerPrepassConfig};
use pipeline::{BuiltinShaders, LayerBlendPipelines, PipelineSet, UsedPipelines};
#[cfg(feature = "vello")]
pub use prepare::VelloRingRecording;
pub use prepare::{
    GlyphRunPaint, InstanceUpload, PrepareConfig, StagedRecording, StagingUploadToken,
};
pub use presentation::SdrPresentationAlpha;
use presentation::SdrSurface;
use record::{PassPinPool, RenderSlotEntry};
pub use record::{RecordStats, RenderSlotCall, UiRenderPass};
pub use registry::ExternalTextureHandle;
use registry::TextureRegistry;
pub(crate) use resources::texture_binding;
pub use resources::{ExternalTextureDesc, TextureLease, TextureSamplerDesc};
use resources::{FrameBuffers, ImageSampler, TextureSlot, frame_layout, texture_layout};
pub use snap::ortho_projection;
use snap::{affine_xy, mul, transformed_bounds};
pub use target::{BackdropCapabilities, PassTargetKey, RendererCapabilities, RendererRequirements};
use texture_transaction::TextureChange;
pub use texture_transaction::TextureTransaction;
use uniforms::Uniforms;

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn noop_device() -> (wgpu::Adapter, wgpu::Device, wgpu::Queue) {
    noop_device_with_limits(wgpu::Limits::default())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
fn noop_device_with_limits(limits: wgpu::Limits) -> (wgpu::Adapter, wgpu::Device, wgpu::Queue) {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::NOOP;
    desc.backend_options.noop = wgpu::NoopBackendOptions::enabled();
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: limits,
        ..Default::default()
    }))
    .unwrap();
    (adapter, device, queue)
}

const IDENTITY: Matrix = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];
type Matrix = [[f32; 4]; 4];

pub(super) fn sanitize_padding(padding: f32) -> f32 {
    if padding.is_finite() && padding > 0.0 {
        padding
    } else {
        0.0
    }
}

/// Configures whether a custom quad material reads the painted scene behind it via group 1.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub enum BackdropSampling {
    /// Does not read the painted scene behind the quad (user groups start at group 1).
    #[default]
    None,
    /// Captures the sharp painted scene behind the quad with zero filter passes (group 1 is backdrop; user groups start at group 2).
    Raw {
        /// Extra logical padding around the quad bounds captured for refraction/displacement.
        padding: f32,
    },
    /// Captures both sharp and blurred scene behind the quad (group 1 is backdrop; user groups start at group 2).
    Blurred {
        /// Logical blur radius in pixels.
        radius: f32,
        /// Vibrancy / saturation hint passed in `FretBackdropParams.saturation`.
        saturation: f32,
        /// Extra logical padding around the quad bounds captured for refraction/displacement.
        padding: f32,
    },
}

impl BackdropSampling {
    pub(super) const fn is_active(self) -> bool {
        !matches!(self, Self::None)
    }

    pub(super) fn sanitized(self) -> Self {
        match self {
            Self::None => Self::None,
            Self::Raw { padding } => Self::Raw {
                padding: sanitize_padding(padding),
            },
            Self::Blurred {
                radius,
                saturation,
                padding,
            } => Self::Blurred {
                radius: if radius.is_finite() && radius > 0.0 {
                    radius
                } else {
                    0.0
                },
                saturation: if saturation.is_finite() {
                    saturation.max(0.0)
                } else {
                    1.0
                },
                padding: sanitize_padding(padding),
            },
        }
    }
}

/// Pipeline and batching contract for one target of a named custom material.
#[derive(Debug)]
#[non_exhaustive]
pub struct MaterialDesc<'a> {
    /// Attachment formats and raster state for which this pipeline was built.
    pub target: PassTargetKey,
    /// Caller-created pipeline using Fret's material layout for group 0.
    pub pipeline: wgpu::RenderPipeline,
    /// The fragment shader applies `fret_clip_coverage`. Required for shaped clips and world space.
    pub shader_clipped: bool,
    /// Four-vertex draws can share a batch. Other vertex counts always preserve paint order.
    pub batchable: bool,
    /// Extra logical padding expanded around quad bounds by `fret_quad_vertex(v, i, padding)`.
    pub padding: f32,
    /// Whether the material samples the scene behind the quad via group 1.
    pub backdrop: BackdropSampling,
    /// Caller layouts starting at group 1 (or group 2 when `backdrop` is active), with optional gaps.
    pub extra_layouts: Vec<Option<&'a wgpu::BindGroupLayout>>,
}

impl<'a> MaterialDesc<'a> {
    /// Describes a pipeline for this attachment format and raster state.
    pub fn new(target: PassTargetKey, pipeline: wgpu::RenderPipeline) -> Self {
        Self {
            target,
            pipeline,
            shader_clipped: false,
            batchable: false,
            padding: 0.0,
            backdrop: BackdropSampling::None,
            extra_layouts: Vec::new(),
        }
    }

    /// Declares whether the fragment shader applies `fret_clip_coverage`.
    #[must_use]
    pub fn with_shader_clipping(mut self, shader_clipped: bool) -> Self {
        self.shader_clipped = shader_clipped;
        self
    }

    /// Controls whether consecutive four-vertex draws can share a batch.
    #[must_use]
    pub fn with_batching(mut self, batchable: bool) -> Self {
        self.batchable = batchable;
        self
    }

    /// Declares the logical padding passed to `fret_quad_vertex` so CPU culling, overlap
    /// ordering, and isolated-layer bounds stay synchronized with the expanded quad geometry.
    /// Non-finite or negative values are clamped to `0.0`.
    #[must_use]
    pub fn with_padding(mut self, padding: f32) -> Self {
        self.padding = sanitize_padding(padding);
        self
    }

    /// Configures group 1 backdrop scene capture for this material.
    #[must_use]
    pub fn with_backdrop(mut self, backdrop: BackdropSampling) -> Self {
        self.backdrop = backdrop.sanitized();
        self
    }

    /// Supplies optional caller layouts starting at group 1 (or group 2 when `backdrop` is active).
    #[must_use]
    pub fn with_extra_layouts(
        mut self,
        layouts: impl IntoIterator<Item = Option<&'a wgpu::BindGroupLayout>>,
    ) -> Self {
        self.extra_layouts = layouts.into_iter().collect();
        while self.extra_layouts.last().is_some_and(Option::is_none) {
            self.extra_layouts.pop();
        }
        self
    }
    /// Supplies consecutive material layouts starting at group 1 (or group 2 when `backdrop` is active).
    #[must_use]
    pub fn with_bind_group_layouts(mut self, layouts: &[&'a wgpu::BindGroupLayout]) -> Self {
        self.extra_layouts = layouts.iter().copied().map(Some).collect();
        self
    }
}

/// A managed fragment function. The renderer samples and clips glyphs.
/// Return premultiplied linear color, including the desired coverage.
#[derive(Debug)]
#[non_exhaustive]
pub struct GlyphMaterialDesc<'a> {
    /// Output attachment and sample state.
    pub target: PassTargetKey,
    /// WGSL defining fret_glyph_material(GlyphMaterialInput).
    pub source: &'a str,
    /// Consecutive user layouts starting at group 2.
    pub bind_group_layouts: &'a [&'a wgpu::BindGroupLayout],
    /// Portable by default.
    pub policy: fret_render::MaterialAdmissionPolicy,
}
impl<'a> GlyphMaterialDesc<'a> {
    /// Creates a portable glyph program without user bindings.
    pub fn new(target: PassTargetKey, source: &'a str) -> Self {
        Self {
            target,
            source,
            bind_group_layouts: &[],
            policy: Default::default(),
        }
    }
    /// Selects user layouts for groups 2 and higher.
    #[must_use]
    pub fn with_bind_group_layouts(mut self, layouts: &'a [&'a wgpu::BindGroupLayout]) -> Self {
        self.bind_group_layouts = layouts;
        self
    }
    /// Selects the admission policy before intersection with the device.
    #[must_use]
    pub fn with_policy(mut self, policy: fret_render::MaterialAdmissionPolicy) -> Self {
        self.policy = policy;
        self
    }
}

/// Errors emitted by [`WgpuUiRenderer`].
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum RenderError {
    /// A built-in render pipeline could not be validated on the caller's device.
    #[error("failed to create built-in pipeline {0}")]
    PipelineCreation(&'static str),
    /// Custom glyph programs require public text on an unrestricted pass.
    #[error("glyph materials require unrestricted public text")]
    RestrictedGlyphMaterial,
    /// Shader or layout admission failed before registration.
    #[error("material admission failed: {0}")]
    MaterialAdmission(#[from] fret_render::MaterialAdmissionError),
    /// The renderer has no implementation for a command in the draw list.
    #[error("unsupported draw command")]
    UnsupportedDrawCommand,
    /// Clip, transform, or layer scopes are unbalanced or cross one another.
    #[error("draw list contains unbalanced or crossing clip, transform, or layer scopes")]
    UnbalancedDrawList,
    /// A draw references an unregistered texture ID.
    #[error("texture {0:?} is not registered")]
    MissingTexture(TextureId),
    /// A viewport belongs to another renderer or its registration was retired.
    #[error("stale external texture registration for {0:?}")]
    StaleExternalTexture(TextureId),
    /// An external texture's properties are incompatible with sampling by the renderer.
    #[error("external texture {id:?}: {reason}")]
    InvalidExternalTexture {
        /// ID being registered or replaced.
        id: TextureId,
        /// Which texture requirement failed.
        reason: &'static str,
    },
    /// wgpu rejected a view or bind group during external texture registration.
    #[error(
        "cannot bind external texture {id:?}. Supply a live, filterable 2D view from the renderer's device with TEXTURE_BINDING usage. {error}"
    )]
    ExternalTextureBinding {
        /// ID being registered or replaced.
        id: TextureId,
        /// wgpu error captured during registration.
        #[source]
        error: wgpu::Error,
    },
    /// The backend requires the asynchronous texture registration or staging API.
    #[error(
        "external texture validation is asynchronous on this backend. Use the async texture API"
    )]
    AsyncTextureValidation,
    /// A staging failure rolled back the texture transaction.
    #[error("texture transaction was rolled back after a staging error")]
    TextureTransactionAborted,
    /// A producer transaction owns this ID until the combined submission settles.
    #[error("texture {0:?} has a staged producer update")]
    PendingTextureMutation(TextureId),
    /// A prepared pass references a staged texture that was rolled back or superseded.
    #[error(
        "a staged texture used by this pass was rolled back or superseded. Prepare the pass again"
    )]
    InvalidatedTextureCandidate,
    /// The material ID has no pipeline registered for the required target.
    #[error("custom material {0:?} is not registered for this pass target")]
    MissingMaterial(MaterialId),
    /// A required caller bind group is absent. Carries the material ID and group index.
    #[error("custom material {0:?} requires a bind group at group {1}")]
    MissingMaterialBindGroup(MaterialId, u32),
    /// A world-space draw uses a material without shader clipping.
    #[error("world-space material {0:?} must apply shader clipping")]
    WorldMaterialRequiresShaderClip(MaterialId),
    /// A shaped clip contains a draw whose material lacks shader clipping.
    #[error("material {0:?} must apply shader clipping inside a shaped clip")]
    ShapedMaterialRequiresShaderClip(MaterialId),
    /// A glyph run references an out-of-bounds glyph range.
    #[error("glyph run is outside the draw list glyph buffer")]
    InvalidGlyphRange,
    /// A quad references an absent decoration.
    #[error("quad decoration is outside the draw list decoration buffer")]
    InvalidDecoration,
    /// A command references a missing frame-local payload.
    #[error("draw command references data outside its draw list side table")]
    InvalidDrawPayload,
    /// The font resolver did not supply the requested local font ID.
    #[error("font {0} could not be resolved for glyph rasterization")]
    MissingFont(u32),
    /// The supplied face for a local font ID could not be loaded.
    #[error("font {0} contains invalid face data")]
    InvalidFont(u32),
    /// A required atlas page or binding is missing after allocation.
    #[error("missing glyph atlas page or binding")]
    GlyphAtlasFull,
    /// The frame exceeds the device's storage binding limit for instance data.
    #[error("the frame's instance data exceeds the device storage binding limit")]
    InstanceBufferFull,
    /// The frame exceeds the device's storage binding limit for an indexed paint table.
    #[error("an indexed paint table exceeds the device storage binding limit")]
    PaintBufferFull,
    /// The frame exceeds a device limit for uniform storage or dynamic offsets.
    #[error("the frame uniforms exceed the device buffer or dynamic offset limit")]
    UniformBufferFull,
    /// The queue could not provide writable staging memory for the instance upload.
    #[error("the queue could not stage the instance upload")]
    InstanceUploadFailed,
    /// A caller-owned staging ring could not encode an upload.
    #[error(transparent)]
    Staging(#[from] crate::StagingError),
    /// The pass needs staged uniforms for a different view, or staged backdrop parameters.
    #[error("this recording needs a staging ring upload before it can draw")]
    RingUploadRequired,
    /// Recording requires acknowledgement of the prepared state's outstanding staging upload.
    #[error("the staging upload must be submitted before drawing this pass state")]
    StagingUploadNotSubmitted,
    /// The logical surface extent or scale is not finite and positive.
    #[error("surface size and scale must be finite and positive")]
    InvalidSurface,
    /// The physical attachment extent is zero or exceeds the device's 2D texture limit.
    #[error("attachment extent must be nonzero and within the device's 2D texture limit")]
    InvalidAttachmentExtent,
    /// The viewport is non-finite, empty or outside the attachment or depth range.
    #[error("invalid render pass viewport")]
    InvalidViewport,
    /// The caller scissor extends beyond the attachment.
    #[error("invalid render pass scissor")]
    InvalidScissor,
    /// An SDR surface pass needs its configured 8-bit presentation texture.
    #[error("SDR presentation requires a single-sampled attachment in the configured format")]
    InvalidPresentationTarget,
    /// Preparing the pass would exceed a configured GPU budget.
    #[error("GPU admission exceeded for {resource:?}: requested {requested}, limit {limit}")]
    GpuAdmissionExceeded {
        /// Resource or operation being limited.
        resource: GpuAdmissionResource,
        /// Amount of work or storage requested in the resource's units.
        requested: u64,
        /// Limit in the same units as `requested`.
        limit: u64,
    },
    /// Computing the attachment sample count overflowed.
    #[error("GPU attachment sample accounting overflowed")]
    GpuAdmissionOverflow,
    /// The color format lacks required blending support on this device.
    #[error("color format {0:?} does not support premultiplied blending on this device")]
    UnsupportedColorFormat(wgpu::TextureFormat),
    /// The requested sample count is unavailable for at least one attachment.
    #[error(
        "sample count {0} is unavailable for the pass attachments (Fret supports 1, 2, 4, and 8)"
    )]
    UnsupportedSampleCount(u32),
    /// The depth or stencil options are unsupported for the attachment format.
    #[error("unsupported depth/stencil format or options")]
    InvalidDepthStencil,
    /// The adapter or device lacks the renderer's required bindings or limits.
    #[error("unsupported device: {0}")]
    UnsupportedDevice(&'static str),
    /// The device lacks bindings required by an indexed paint pipeline.
    #[error("the device lacks the additional bindings required for indexed paint")]
    UnsupportedIndexedPaint,
    /// The device has no suitable compositing target for isolated layers.
    #[error("no supported blendable and filterable color target for isolated layers")]
    UnsupportedLayerTarget,
    /// The pass state was created by another renderer.
    #[error("pass state belongs to a different renderer")]
    ForeignPassState,
    /// The pass released its prepared atlas leases. Prepare it again before recording.
    #[error("prepared atlas pins have been released")]
    AtlasPinsReleased,
    /// A public cache belongs to another device generation.
    #[error("glyph cache belongs to a different device or adapter")]
    ForeignGlyphCache,
    /// Unsupported recipe version, duplicate keys or malformed page data.
    #[error("invalid static glyph page or incompatible bake version")]
    InvalidStaticGlyphPage,
    /// Only public text may be prewarmed.
    #[error("private and sandbox text cannot be prewarmed")]
    RestrictedGlyphPrewarm,
    /// The shared cache cannot reserve this many distinct dynamic pages.
    #[error("glyph pin request would hold {requested} pages, limit is {limit}")]
    GlyphPinLimitExceeded {
        /// Total pages across all handles including this request.
        requested: usize,
        /// Effective ceiling after reserving transient atlas capacity.
        limit: usize,
    },
    /// The pipeline cache was created by another renderer.
    #[error("pipeline cache belongs to a different renderer")]
    ForeignPipelineCache,
    /// The target format or device cannot support backdrop capture and filtering.
    #[error(
        "screen backdrop blur requires a filterable scene color format and a supported blur target"
    )]
    UnsupportedBackdropTarget,
    /// The pass's depth or stencil state is incompatible with backdrop replay.
    #[error("a backdrop prefix cannot replay depth- or stencil-masked HUD draws")]
    UnsupportedBackdropDepthStencil,
    /// A material's backdrop pipeline differs from its main pass clipping or batching contract.
    #[error("backdrop material {0:?} must match the main pass clipping and batching modes")]
    IncompatibleBackdropMaterial(MaterialId),
    /// The supplied scene color texture is incompatible with the backdrop capture.
    #[error(
        "backdrop source must be a copyable single-sampled 2D texture matching the pass extent and format"
    )]
    InvalidBackdropSource,
    /// Backdrop blur was requested for a viewport other than the full attachment and depth range.
    #[error(
        "backdrop blur requires a full attachment viewport with depth range 0..1. Render each sub-viewport to a separate target, then composite it into the larger attachment"
    )]
    UnsupportedBackdropViewport,
    /// The prepared surface's physical extent differs from the backdrop attachment size.
    #[error(
        "the prepared surface's logical extent times its scale must match the backdrop attachment size. Prepare the surface for that physical extent or use a separate target"
    )]
    BackdropExtentMismatch,
    /// The backdrop pass used a projection other than the prepared screen projection.
    #[error("backdrop blur requires the prepared surface's screen projection. Use render_screen")]
    UnsupportedBackdropProjection,
    /// The backdrop scissor extends outside the attachment.
    #[error("backdrop scissor must fit within the attachment")]
    InvalidBackdropScissor,
    /// The recording scissor and backdrop prepass scissor differ.
    #[error(
        "backdrop scissor differs from the prepass. Supply the same scissor to LayerPrepassConfig::with_scissor and UiRenderPass::with_scissor"
    )]
    BackdropScissorMismatch,
    /// Layer or backdrop commands require a successful prepass before recording.
    #[error("record prepare_layers before rendering a frame with isolated layers or backdrop blur")]
    LayersNotPrepared,
    /// Recording a world-space surface requires an explicit projection.
    #[error("a world-space surface requires an explicit projection")]
    ProjectionRequired,
    /// A render slot was found inside an isolated layer instead of the caller's root pass.
    #[error("render slots are only supported in the root render pass")]
    RenderSlotInIsolatedLayer,
    /// The sandbox pass changed its prepared extent or required screen projection.
    #[error(
        "a sandbox pass requires its prepared attachment extent and, for screen UI, its normal projection"
    )]
    SandboxProjection,
    /// A sandbox pass requested a host render slot or custom GPU pipeline.
    #[error("sandbox passes cannot invoke host render slots or custom GPU pipelines")]
    SandboxHostDraw,
}

/// Statistics for a successfully prepared frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FrameStats {
    /// Quad instances prepared for built-in drawing pipelines.
    pub quad_instances: u32,
    /// Sprite instances prepared for atlas sampling.
    pub sprite_instances: u32,
    /// Public text glyph and vector icon instances prepared for atlas sampling.
    pub glyph_instances: u32,
    /// Prepared draws sampling external texture views.
    pub external_textures: u32,
    /// Prepared instances using registered material pipelines.
    pub custom_materials: u32,
    /// Clip pushes and pops processed during preparation.
    pub clip_changes: u32,
    /// Draw calls represented by the prepared batches and their composites.
    pub draw_calls: u32,
    /// Counts grouped by the reason for each draw boundary.
    pub batch_breaks: BatchBreakCounts,
    /// Bytes uploaded to instance, clip, decoration, and indexed paint storage.
    /// Rounded up to 4 KiB for private text to avoid reporting exact instance counts.
    pub instance_upload_bytes: u64,
    /// Physical pixel area of the prepared surface.
    pub viewport_pixels: u64,
    /// Sum of outward-rounded, clipped pixel bounds, excluding private text.
    /// World panels use surface-local raster pixels before camera projection.
    /// Scroll-aware prepares evaluate moving quads at their active scroll offsets without
    /// overscan padding and refresh this estimate on offset-only reuse frames.
    pub estimated_shaded_pixels: u64,
    /// Shaded pixels divided by viewport pixels, in thousandths of one viewport.
    pub estimated_overdraw_thousandths: u32,
    /// Main target area plus active regions of encoded prepasses, backdrop copies,
    /// and any intermediate SDR presentation blit pass.
    pub pass_pixel_traffic: u64,
    /// Public text and vector icon rasterizations, including attempts producing no ink.
    pub atlas_rasterizations: u32,
    /// Successful vector distance bakes.
    pub mtsdf_vector_rasterizations: u32,
    /// Reasons for distance fallback, without font or glyph identifiers.
    pub mtsdf_edt_fallbacks: fret_render::raster::MtsdfFallbackCounts,
    /// Visible placements served by mounted pages.
    pub static_glyph_hits: u32,
    /// Visible placements served by dynamic tiles.
    pub dynamic_glyph_hits: u32,
    /// Temporary coverage placements pending distance work.
    pub provisional_glyph_substitutions: u32,
    /// Bytes awaiting recorded lease retirement.
    pub retired_inflight_bytes: u64,
    /// Dynamic bytes retained by other prepared passes.
    pub prepared_peer_bytes: u64,
    /// Bytes uploaded to the shared public atlas.
    pub atlas_upload_bytes: u64,
    /// Public atlas texture upload operations after adjacent tiles are coalesced.
    pub atlas_uploads: u32,
    /// Compositing render passes encoded by `prepare_layers`, excluding filter kernels.
    pub layer_pass_count: u32,
    /// Backdrop reduction and separable filtering passes encoded by `prepare_layers`.
    pub filter_pass_count: u32,
    /// Bytes copied by backdrop capture commands, counting each source region once.
    pub backdrop_copy_bytes: u64,
    /// Peak texture bytes owned by this pass state's layer and backdrop prepasses.
    pub peak_offscreen_attachment_bytes: u64,
    /// Texture bytes resident in active and idle isolated layer targets after the prepass.
    pub layer_attachment_bytes: u64,
    /// Texture bytes resident in active backdrop captures and filter targets after the prepass.
    pub backdrop_attachment_bytes: u64,
    /// Estimated public and private atlas, peak offscreen attachment, and instance upload bytes.
    /// Prepare reports atlas residency. Layer preparation adds attachment and upload bytes.
    pub peak_vram_estimate_bytes: u64,
    /// Public atlas page evictions or recycles. Does not include private text.
    pub glyph_evictions: u32,
    /// Public tiles released by partial page recycling, excluding whole-page resets.
    pub reclaimed_tiles: u32,
    /// Public atlas texture pages charged to this pass, including retired leases.
    pub atlas_pages: usize,
    /// Public atlas texture bytes charged to this pass, including retired leases.
    pub atlas_bytes: u64,
    /// Resident and retired private atlas pages for this pass, without glyph details.
    pub private_atlas_pages: usize,
    /// Resident and retired private atlas texture bytes for this pass.
    pub private_atlas_bytes: u64,
    /// Visible public glyphs and icons omitted because the atlas budget was exhausted.
    pub budget_dropped_glyphs: u32,
    /// Public glyph raster requests deferred to the next preparation.
    pub deferred_glyph_rasters: u32,
}

impl FrameStats {
    /// Edits the fields of a statistics value and returns the updated value.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Returns the estimated number of viewport equivalents shaded by UI primitives.
    pub fn estimated_overdraw(&self) -> f32 {
        self.estimated_overdraw_thousandths as f32 / 1000.0
    }

    fn set_draw_coverage(&mut self, extent: [u32; 2], shaded_pixels: u64) {
        self.viewport_pixels = pixel_area(extent);
        self.estimated_shaded_pixels = shaded_pixels;
        self.estimated_overdraw_thousandths = ((u128::from(shaded_pixels) * 1000)
            / u128::from(self.viewport_pixels.max(1)))
        .min(u128::from(u32::MAX)) as u32;
        self.pass_pixel_traffic = self.viewport_pixels;
    }

    fn reset_prepasses(&mut self) {
        self.layer_pass_count = 0;
        self.filter_pass_count = 0;
        self.backdrop_copy_bytes = 0;
        self.peak_offscreen_attachment_bytes = 0;
        self.pass_pixel_traffic = self.viewport_pixels;
        self.layer_attachment_bytes = 0;
        self.backdrop_attachment_bytes = 0;
        self.peak_vram_estimate_bytes = self.atlas_residency_bytes();
    }

    fn add_pass_pixels(&mut self, pixels: u64) {
        self.pass_pixel_traffic = self.pass_pixel_traffic.saturating_add(pixels);
    }

    fn finish_attachment_stats(
        &mut self,
        [layers, backdrop, presentation]: [u64; 3],
        previous: u64,
    ) {
        self.layer_attachment_bytes = layers;
        self.backdrop_attachment_bytes = backdrop;
        let active = layers.saturating_add(backdrop).saturating_add(presentation);
        self.peak_offscreen_attachment_bytes = active.max(previous);
        self.peak_vram_estimate_bytes = self
            .atlas_residency_bytes()
            .saturating_add(self.peak_offscreen_attachment_bytes)
            .saturating_add(self.instance_upload_bytes);
    }

    fn atlas_residency_bytes(&self) -> u64 {
        self.atlas_bytes.saturating_add(self.private_atlas_bytes)
    }

    fn backdrop_copy(&mut self, texture: &wgpu::Texture, [width, height]: [u32; 2]) {
        let pixels = pixel_area([width, height]);
        let bytes_per_pixel = u64::from(texture.format().block_copy_size(None).unwrap_or(0));
        self.backdrop_copy_bytes = self
            .backdrop_copy_bytes
            .saturating_add(pixels.saturating_mul(bytes_per_pixel));
        self.add_pass_pixels(pixels);
    }
}

fn pixel_area([width, height]: [u32; 2]) -> u64 {
    u64::from(width) * u64::from(height)
}

#[derive(Debug)]
struct Material {
    distance_pipeline: Option<wgpu::RenderPipeline>,
    revision: u64,
    content_revision: AtomicU64,
    pipeline: wgpu::RenderPipeline,
    shader_clipped: bool,
    enforce_rect_scissor: bool,
    batchable: bool,
    padding: f32,
    backdrop: BackdropSampling,
    extra_layouts: Vec<Option<wgpu::BindGroupLayout>>,
    extra_groups: Mutex<Vec<Option<wgpu::BindGroup>>>,
}

impl Material {
    fn first_user_group(&self) -> u32 {
        if self.distance_pipeline.is_some() || self.backdrop.is_active() {
            2
        } else {
            1
        }
    }

    fn content_revision(&self) -> u64 {
        self.content_revision.load(Ordering::Relaxed)
    }

    fn bump_content_revision(&self) {
        self.content_revision.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Debug)]
enum BatchResources {
    None,
    SimpleImage,
    Glyph {
        binding: wgpu::BindGroup,
        distance: bool,
        material: Option<Arc<Material>>,
    },
    Custom(Arc<Material>),
    Inactive,
}

#[derive(Debug)]
struct PreparedTexture {
    geometry_revision: u64,
    content_revision: u64,
    // Collection can consult a texture before clipping its last draw. Only recorded
    // batches pin a binding, including its candidate provenance.
    binding: Option<Arc<TextureSlot>>,
}

#[derive(Debug, Clone, Copy)]
struct PreparedMaterial {
    revision: u64,
    content_revision: u64,
}

impl PreparedMaterial {
    fn from_material(material: &Material) -> Self {
        Self {
            revision: material.revision,
            content_revision: material.content_revision(),
        }
    }
}

#[derive(Debug, Default)]
struct ResourceRevisions {
    textures: FxHashMap<TextureId, PreparedTexture>,
    materials: FxHashMap<(MaterialId, PassTargetKey), PreparedMaterial>,
}

impl ResourceRevisions {
    fn record_material(&mut self, id: MaterialId, target: PassTargetKey, material: &Material) {
        self.materials
            .insert((id, target), PreparedMaterial::from_material(material));
    }
}

#[derive(Debug, Default)]
struct CaptureLabels {
    layers: fret_render::draw_list::DrawDebugMarkers,
    backdrops: fret_render::draw_list::DrawDebugMarkers,
    items: fret_render::draw_list::DrawDebugMarkers,
}

#[derive(Debug, Default)]
struct Geometry {
    texture_flags: FxHashMap<TextureId, u32>,
    labels: Option<Box<CaptureLabels>>,
    clips: Vec<(ClipState, ClipState)>,
    clip_records: Vec<clip::ClipRecord>,
    polygon_planes: Vec<clip::GpuClip>,
    transform_stack: Vec<(Matrix, Option<usize>, fret_render::SnapMode)>,
    transforms: Vec<Matrix>,
    transform_ids: FxHashMap<[u32; 16], usize>,
    layers: LayerGeometry,
    backdrops: Vec<BackdropDraw>,
    render_slots: Vec<RenderSlotEntry>,
    batcher: Batcher,
    flat_order: geometry::FlatOrder,
    instances: instances::Instances,
    gpu_clips: Vec<clip::GpuClip>,
    shading_extent: [u32; 2],
    shaded_pixels: u64,
    sandbox_flux: Option<u64>,
    private_run: Option<geometry::PrivateRun>,
    sandbox_scale: f32,
    sandbox_samples: u32,
    sandbox_exact_screen: bool,
    world_bounds: Option<Bounds>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PrepareSignature {
    layer_target: Option<PassTargetKey>,
    draw_list: DrawListCacheKey,
    mode: DistanceFieldMode,
    text_mode: fret_render::TextRenderMode,
    text_policy: crate::TextRenderPolicy,
    paint_payloads: Option<PaintPayloadCacheKey>,
    logical_size: (f32, f32),
    scale: f32,
    world_space: bool,
    admission: GpuAdmissionLimits,
    sandbox: Option<SandboxRenderQuota>,
    private_glyph_budget: GlyphAtlasBudget,
    target: PassTargetKey,
}

/// Whether the most recent successful prepare reused the entire draw stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrepareReuseOutcome {
    /// Geometry and instance uploads were both reused without scroll updates.
    Hit,
    /// Whole-frame reuse was unavailable for the given reason.
    Miss(PrepareFallbackReason),
}

/// The first condition that prevented whole-frame prepare reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PrepareFallbackReason {
    /// This state has no previously prepared frame.
    NoPreviousFrame,
    /// The prior staging upload was not acknowledged.
    StagingNotSubmitted,
    /// A font was unavailable during the previous prepare.
    UnresolvedFont,
    /// Atlas work remains to be retried.
    DeferredGlyphs,
    /// The upload path or queue changed.
    UploadPathChanged,
    /// The draw list identity, revision, font scope, or paint tables changed.
    DrawListChanged,
    /// Surface dimensions, scale, mode, or attachment extent changed.
    SurfaceChanged,
    /// The pass target changed.
    TargetChanged,
    /// The admission policy changed.
    AdmissionChanged,
    /// The glyph atlas was reset.
    AtlasChanged,
    /// A texture or material registration changed.
    ResourcesChanged,
    /// The frame uses the scroll-aware prepare path.
    ScrollOffsets,
}

#[derive(Debug)]
struct PreparedPass {
    // Keep target choices local to the prepared frame across other surfaces' prepares.
    root_pipelines: UsedPipelines,
    layer_pipelines: UsedPipelines,
    prefix_pipelines: UsedPipelines,
    runs: Option<Arc<[GlyphRunPaint]>>,
    style: prepare::FrameStyle,
    queue: Option<wgpu::Queue>,
    signature: PrepareSignature,
    surface: UiSurface,
    awaiting_staging_submission: bool,
    reuse: PrepareReuseOutcome,
    unresolved_font: bool,
    retry_pressure: crate::GlyphAtlasPressure,
    budget_exhausted: bool,
    public_atlas: crate::atlas::AtlasRevisions,
    private_atlas: crate::atlas::AtlasRevisions,
    consulted_atlas: bool,
    has_private_text: bool,
    shared_upload_serial: Option<u64>,
    viewport_size: [f32; 2],
    pixel_extent: [u32; 2],
    max_texture_dimension: u32,
    presentation_blit: bool,
}

/// Reusable instance storage, batching, and uniforms for one surface.
/// Submit all recorded draws before preparing this same state again.
pub struct UiPassState {
    renderer_id: Arc<()>,
    frame_buffers: FrameBuffers,
    paint_buffers: Option<Box<PaintBuffers>>,
    uniforms: Mutex<Uniforms>,
    geometry: Geometry,
    resources: Vec<BatchResources>,
    revisions: ResourceRevisions,
    pipeline_pins: [Option<Arc<()>>; 2],
    glyph_pins: Arc<GlyphPins>,
    pins_released: bool,
    glyph_ink: GlyphInkCache,
    sandbox: Option<Box<SandboxPass>>,
    backdrop: Option<Box<BackdropState>>,
    layers: Option<Box<LayerState>>,
    sdr_surface: Option<Box<SdrSurface>>,
    host_surface_debug_labels: bool,
    prepared: Option<PreparedPass>,
    last_stats: FrameStats,
    hdr_white_scale: f32,
    hdr_headroom: Option<f32>,
    target_encoding: ColorTransfer,
    glyph_display_transfer: ColorTransfer,
}

// The geometry, upload buffers and ink cache can retain private text after a pass.
impl std::fmt::Debug for UiPassState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiPassState")
            .field("prepared", &self.prepared.is_some())
            .field("last_stats", &self.last_stats)
            .finish_non_exhaustive()
    }
}

impl Drop for UiPassState {
    fn drop(&mut self) {
        self.glyph_pins.retire();
    }
}

impl UiPassState {
    /// Drops transient compositing targets and the prepared frame's resource pins.
    /// Prepare again before recording. Commands already submitted retain their resources.
    pub fn purge_vram(&mut self) {
        self.pins_released = false;
        self.prepared = None;
        self.paint_buffers = None;
        self.drop_compositing_targets();
        if let Some(surface) = &mut self.sdr_surface {
            surface.linear = None;
        }
        self.resources.clear();
        self.revisions.textures.clear();
        self.revisions.materials.clear();
        self.pipeline_pins = [None, None];
        self.glyph_pins.retire();
        self.glyph_pins = Arc::default();
        self.glyph_ink = GlyphInkCache::default();
        if let Some(sandbox) = &mut self.sandbox {
            sandbox.public.clear();
            if let Some(private) = &mut sandbox.private {
                private.clear();
            }
        }
        self.last_stats = FrameStats::default();
    }

    /// Releases prepared leases while keeping geometry and frame buffer capacity.
    /// Recorded draws retain their leases independently until submission completes.
    pub fn release_prepared_atlas_pins(&mut self) {
        if self.prepared.is_some() && !self.pins_released {
            self.pins_released = true;
            self.glyph_pins.retire();
            if let Some(pins) = Arc::get_mut(&mut self.glyph_pins) {
                pins.release_retired();
            } else {
                // A recorded pass still owns this set until its submission completes.
                self.glyph_pins = Arc::default();
            }
            self.resources.clear();
        }
    }

    fn clear_glyph_pins(&mut self) {
        if let Some(pins) = Arc::get_mut(&mut self.glyph_pins) {
            pins.release_prepared();
            pins.pages.clear();
        } else {
            self.glyph_pins.retire();
            self.glyph_pins = Arc::default();
        }
    }

    /// Number of backdrop captures required by the current screen pass.
    pub fn backdrop_count(&self) -> usize {
        self.prepared
            .as_ref()
            .and(self.backdrop.as_ref())
            .map_or(0, |backdrop| backdrop.count())
    }

    /// Number of visible isolated layer scopes in the current frame.
    pub fn layer_count(&self) -> usize {
        self.prepared
            .as_ref()
            .map_or(0, |_| self.geometry.layers.active_count)
    }

    /// Reports whether this state holds a prepared [`UiSurface::WorldSpace3D`] pass (`Some(true)`),
    /// a screen/offscreen pass (`Some(false)`), or no prepared pass (`None`).
    pub fn prepared_world_space(&self) -> Option<bool> {
        self.prepared
            .as_ref()
            .map(|frame| frame.signature.world_space)
    }

    /// Reports whether the currently prepared pass targets [`UiSurface::WorldSpace3D`].
    pub fn is_world_space(&self) -> bool {
        self.prepared_world_space() == Some(true)
    }

    /// Returns the latest preparation statistics, including any recorded prepass work.
    pub fn last_stats(&self) -> FrameStats {
        let mut stats = self.last_stats;
        if stats.viewport_pixels == 0
            && let Some(frame) = &self.prepared
        {
            stats.set_draw_coverage(frame.pixel_extent, 0);
            stats.add_pass_pixels(self.presentation_blit_pixels(frame.pixel_extent));
        }
        stats
    }

    /// Visits the prepared batch boundaries in draw order without allocating a trace buffer.
    /// Frames with private text omit the trace because instance offsets reveal run lengths.
    pub fn batch_trace(&self) -> impl Iterator<Item = crate::BatchBreak> + '_ {
        self.prepared
            .iter()
            .filter(|pass| !pass.has_private_text)
            .flat_map(|_| self.geometry.batcher.trace())
    }

    /// Reports the reuse outcome of the current prepared frame, if available.
    pub fn prepare_reuse_outcome(&self) -> Option<PrepareReuseOutcome> {
        self.prepared.as_ref().map(|frame| frame.reuse)
    }

    /// Whether another prepare is needed to finish glyph work for the current frame.
    pub fn has_deferred_glyphs(&self) -> bool {
        self.prepared
            .as_ref()
            .is_some_and(|frame| frame.retry_pressure != crate::GlyphAtlasPressure::None)
    }

    /// Whether the prepared frame omitted glyphs that cannot fit the current budget.
    pub fn has_budget_dropped_glyphs(&self) -> bool {
        self.prepared
            .as_ref()
            .is_some_and(|frame| frame.budget_exhausted)
    }

    /// Reports retryable pressure first. Check [Self::has_budget_dropped_glyphs]
    /// separately for simultaneous budget omissions.
    pub fn glyph_atlas_pressure(&self) -> crate::GlyphAtlasPressure {
        self.prepared
            .as_ref()
            .map_or(crate::GlyphAtlasPressure::None, |frame| {
                frame
                    .retry_pressure
                    .with_budget_status(frame.budget_exhausted)
            })
    }

    /// Sets the multiplier for linear RGB on `Rgba16Float`, `Rgba32Float`, and `Rgb10a2Unorm`.
    pub fn set_hdr_white_scale(&mut self, scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            self.hdr_white_scale = scale;
        }
    }

    /// Applies the host's paper white and peak calibration to subsequent recording.
    /// This changes color uniforms without invalidating instances or glyphs.
    pub fn set_surface_calibration(&mut self, mapping: fret_render::SurfaceMapping) {
        self.hdr_white_scale = mapping.sdr_white_scale();
        self.hdr_headroom = Some(mapping.hdr_headroom());
    }

    /// Restores unit SDR white and disables peak mapping for uncalibrated output.
    pub fn clear_surface_calibration(&mut self) {
        self.hdr_white_scale = 1.0;
        self.hdr_headroom = None;
    }

    /// Returns the calibrated display peak relative to paper white, when known.
    pub fn hdr_headroom(&self) -> Option<f32> {
        self.hdr_headroom
    }

    /// Sets the output transfer for caller-owned attachments without hardware sRGB encoding.
    /// With `Srgb`, the shader encodes before blending in sRGB space. SDR surface passes
    /// always composite in linear light and encode at presentation.
    pub fn set_target_encoding(&mut self, encoding: ColorTransfer) {
        if self.sdr_surface.is_none() {
            self.target_encoding = encoding;
        }
    }

    /// Sets the display transfer used to compensate the optical weight of grayscale text edges.
    /// Defaults to `Srgb` for linear blending presented through an sRGB display transfer.
    /// When the root blends in software sRGB, the root and its layers skip display compensation.
    /// HDR white scale is configured separately.
    /// Set this before recording the pass, including [`WgpuUiRenderer::prepare_layers`].
    pub fn set_glyph_display_transfer(&mut self, transfer: ColorTransfer) {
        self.glyph_display_transfer = transfer;
    }
}

pub(super) const MAX_GLYPH_PIN_SCRATCH_CAP: usize = 64;

/// A [`wgpu::PipelineCache`] bound to the [`WgpuUiRenderer`] that created it.
///
/// The renderer checks this wrapper's provenance before installation.
#[derive(Debug, Clone)]
pub struct RendererPipelineCache {
    renderer_id: Arc<()>,
    cache: wgpu::PipelineCache,
}

impl RendererPipelineCache {
    /// Returns the underlying `wgpu` pipeline cache, for example to read serialized data.
    pub fn as_wgpu(&self) -> &wgpu::PipelineCache {
        &self.cache
    }

    /// Consumes this wrapper and returns the underlying `wgpu` pipeline cache.
    pub fn into_wgpu(self) -> wgpu::PipelineCache {
        self.cache
    }
}

type Observer<'a> = Option<&'a dyn crate::GpuStartupObserver>;

/// Ends a startup stage on its originating thread, including during unwinding.
///
/// ```compile_fail
/// fn require_send<T: Send>() {}
/// require_send::<fret_wgpu::PrepareSpan<'static>>();
/// ```
///
/// ```compile_fail
/// fn require_sync<T: Sync>() {}
/// require_sync::<fret_wgpu::PrepareSpan<'static>>();
/// ```
#[must_use]
#[derive(Debug)]
pub struct PrepareSpan<'a>(
    &'a dyn crate::GpuStartupObserver,
    std::marker::PhantomData<*mut ()>,
);

impl Drop for PrepareSpan<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.0.prepare_finished()
            }));
        } else {
            self.0.prepare_finished();
        }
    }
}

/// Opens a stage for a single prepare or host upload operation.
pub fn prepare_span(
    observer: Option<&dyn crate::GpuStartupObserver>,
    stage: crate::PrepareStage,
) -> Option<PrepareSpan<'_>> {
    observer.map(|observer| {
        observer.prepare_started(stage);
        PrepareSpan(observer, std::marker::PhantomData)
    })
}

#[test]
fn panicking_prepare_finish_does_not_double_panic() {
    #[derive(Debug)]
    struct Panics;
    impl crate::GpuStartupObserver for Panics {
        fn renderer_started(&self) {}
        fn submit_started(&self) {}
        fn submit_finished(&self) {}
        fn prepare_finished(&self) {
            panic!("nested");
        }
    }
    let result = std::panic::catch_unwind(|| {
        let _span = prepare_span(Some(&Panics), crate::PrepareStage::Upload);
        panic!("original");
    });
    assert_eq!(
        result.unwrap_err().downcast_ref::<&str>(),
        Some(&"original")
    );
}

/// Device-shared pipelines, glyph atlas, textures, and custom materials.
pub struct WgpuUiRenderer {
    device: wgpu::Device,
    capabilities: RendererCapabilities,
    id: Arc<()>,
    frame_layout: wgpu::BindGroupLayout,
    backdrop_material_layout: wgpu::BindGroupLayout,
    textures_layout: wgpu::BindGroupLayout,
    images_layout: wgpu::BindGroupLayout,
    sdf_layout: wgpu::BindGroupLayout,
    samplers: FxHashMap<TextureSamplerDesc, ImageSampler>,
    shaders: BuiltinShaders,
    pub(crate) studio_shader: Option<(wgpu::ShaderModule, wgpu::PipelineLayout)>,
    pipeline_cache: Option<RendererPipelineCache>,
    pipelines: FxHashMap<PassTargetKey, PipelineSet>,
    layer_pipelines: FxHashMap<(PassTargetKey, BlendMode, bool), LayerBlendPipelines>,
    backdrop_pipelines: Option<Box<BackdropPipelines>>,
    admission_limits: GpuAdmissionLimits,
    text_policy: crate::TextRenderPolicy,
    faces: warmup::Faces<'static>,
    #[cfg(test)]
    collections: usize,
    admission_geometry: Geometry,
    admission_revisions: ResourceRevisions,
    glyph_pin_scratch: Vec<crate::atlas::GlyphPagePin>,
    textures: TextureRegistry,
    texture_changes: Vec<TextureChange>,
    glyph_material_names: FxHashMap<Box<str>, MaterialId>,
    material_names: FxHashMap<Box<str>, MaterialId>,
    materials: FxHashMap<(MaterialId, PassTargetKey), Arc<Material>>,
    atlas: SharedGlyphCache,
    private_atlas: Option<Box<GlyphAtlas>>,
    private_glyph_budget: GlyphAtlasBudget,
    max_new_glyphs: u32,
    gamma: GammaParams,
    registration_serial: u64,
    next_material_id: u32,
    pipeline_owners: FxHashMap<PassTargetKey, Arc<()>>,
    pass_pin_pool: Arc<PassPinPool>,
}

// Admission scratch can contain the previous restricted pass's instance data.
impl std::fmt::Debug for WgpuUiRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WgpuUiRenderer")
            .field("capabilities", &self.capabilities)
            .field("private_glyph_budget", &self.private_glyph_budget)
            .finish_non_exhaustive()
    }
}

impl SharedGlyphCache {
    /// Creates a renderer directly from the retained device generation.
    pub fn create_renderer(&self) -> Result<WgpuUiRenderer, RenderError> {
        WgpuUiRenderer::with_glyph_cache(&self.0.device, &self.0.adapter, self.clone())
    }
    /// Creates a public cache bound to this exact device and adapter.
    pub fn new(
        device: &wgpu::Device,
        adapter: &wgpu::Adapter,
        budget: GlyphAtlasBudget,
    ) -> Result<Self, RenderError> {
        target::validate_device(&device.limits(), adapter.get_downlevel_capabilities().flags)?;
        let mut atlas = GlyphAtlas::new(
            &texture_layout(device),
            &resources::sampled_texture_layout(device, wgpu::TextureViewDimension::D2Array),
            &TextureSamplerDesc::LINEAR.create(device),
        );
        atlas.set_budget(budget);
        Ok(Self::from_atlas(device, adapter, atlas))
    }
}

impl WgpuUiRenderer {
    /// Creates a renderer using the adapter that produced `device`.
    pub fn new(device: &wgpu::Device, adapter: &wgpu::Adapter) -> Result<Self, RenderError> {
        Self::build(device, adapter, None)
    }

    /// Uses the supplied public cache. Private and restricted atlases remain local.
    /// Moved and cloned device handles are accepted. As with staging rings, device
    /// equality is a best-effort identity check within one wgpu instance.
    pub fn with_glyph_cache(
        device: &wgpu::Device,
        adapter: &wgpu::Adapter,
        atlas: SharedGlyphCache,
    ) -> Result<Self, RenderError> {
        if &atlas.0.device != device
            || &atlas.0.adapter != adapter
            || atlas.0.device.features() != device.features()
            || atlas.0.device.limits() != device.limits()
            || atlas.0.device.adapter_info() != device.adapter_info()
        {
            return Err(RenderError::ForeignGlyphCache);
        }
        Self::build(device, adapter, Some(atlas))
    }

    fn build(
        device: &wgpu::Device,
        adapter: &wgpu::Adapter,
        atlas: Option<SharedGlyphCache>,
    ) -> Result<Self, RenderError> {
        let capabilities = RendererCapabilities::for_device(adapter, device);
        target::validate_device(&device.limits(), adapter.get_downlevel_capabilities().flags)?;
        let frame_layout = frame_layout(device);
        let backdrop_material_layout = backdrop::backdrop_material_layout(device);
        let textures_layout = texture_layout(device);
        let images_layout = resources::image_texture_layout(device);
        let sdf_layout =
            resources::sampled_texture_layout(device, wgpu::TextureViewDimension::D2Array);
        let linear = ImageSampler::new(device, TextureSamplerDesc::LINEAR);
        // The default atlas uses this renderer's exact layouts and sampler.
        let atlas = atlas.unwrap_or_else(|| {
            SharedGlyphCache::from_atlas(
                device,
                adapter,
                GlyphAtlas::new(&textures_layout, &sdf_layout, &linear.sampler),
            )
        });
        let shaders = BuiltinShaders::default();

        let mut samplers = FxHashMap::default();
        samplers.insert(TextureSamplerDesc::LINEAR, linear);
        Ok(Self {
            device: device.clone(),
            capabilities,
            id: Arc::new(()),
            frame_layout,
            backdrop_material_layout,
            textures_layout,
            images_layout,
            sdf_layout,
            samplers,
            shaders,
            studio_shader: None,
            pipeline_cache: None,
            pipelines: FxHashMap::default(),
            layer_pipelines: FxHashMap::default(),
            backdrop_pipelines: None,
            admission_limits: GpuAdmissionLimits::default(),
            text_policy: Default::default(),
            faces: Default::default(),
            #[cfg(test)]
            collections: 0,
            admission_geometry: Geometry::default(),
            admission_revisions: ResourceRevisions::default(),
            glyph_pin_scratch: Vec::new(),
            textures: TextureRegistry::default(),
            texture_changes: Vec::new(),
            glyph_material_names: FxHashMap::default(),
            material_names: FxHashMap::default(),
            materials: FxHashMap::default(),
            atlas,
            private_atlas: None,
            private_glyph_budget: RenderBudgetPreset::recommended_for(adapter)
                .private_glyph_atlas_budget(),
            max_new_glyphs: crate::FrameGlyphBudget::default().max_new_glyphs,
            gamma: GammaParams::platform_default(),
            registration_serial: 0,
            next_material_id: 1,
            pipeline_owners: FxHashMap::default(),
            pass_pin_pool: Arc::default(),
        })
    }

    /// Sets the limits used to admit subsequent preparations on this renderer.
    /// A rejected preparation leaves the last admitted pass available for recording.
    pub fn set_gpu_admission_limits(&mut self, limits: GpuAdmissionLimits) {
        self.admission_limits = limits;
    }

    /// Sets shared warmup admission for future requests. Live leases remain valid.
    pub fn set_admission_limits(&mut self, limits: crate::AdmissionLimits) {
        self.atlas.lock().admission = limits;
    }

    /// Sets the raster policy for subsequent prepares and warmups on this renderer.
    pub fn set_text_render_policy(&mut self, policy: crate::TextRenderPolicy) {
        self.text_policy = policy.normalized();
    }

    /// Creates a pipeline cache bound to this renderer's device.
    ///
    /// Returns `None` without calling `create` unless this renderer's device enabled
    /// [`wgpu::Features::PIPELINE_CACHE`]. Callers construct the underlying cache from the
    /// yielded device reference (for example via `unsafe { device.create_pipeline_cache(&desc) }`).
    /// Always create a fresh handle on that exact device. wgpu exposes no device
    /// identity on a raw cache, so rewrapping an existing handle defeats the ownership
    /// check. Resolve creation errors before installation when using this API directly.
    pub fn create_pipeline_cache(
        &self,
        create: impl FnOnce(&wgpu::Device) -> wgpu::PipelineCache,
    ) -> Option<RendererPipelineCache> {
        if !self
            .device
            .features()
            .contains(wgpu::Features::PIPELINE_CACHE)
        {
            return None;
        }
        Some(RendererPipelineCache {
            renderer_id: Arc::clone(&self.id),
            cache: create(&self.device),
        })
    }

    /// Attaches a pipeline cache created by [`Self::create_pipeline_cache`] for subsequent
    /// built-in pipeline compilations, or detaches the active cache when `None`.
    ///
    /// Returns [`RenderError::ForeignPipelineCache`] if `cache` belongs to another renderer.
    pub fn set_pipeline_cache(
        &mut self,
        cache: Option<RendererPipelineCache>,
    ) -> Result<(), RenderError> {
        if let Some(cache) = cache {
            self.check_pipeline_cache_owner(&cache.renderer_id)?;
            self.pipeline_cache = Some(cache);
        } else {
            self.pipeline_cache = None;
        }
        Ok(())
    }

    /// Returns the attached pipeline cache, if any.
    pub fn pipeline_cache(&self) -> Option<&RendererPipelineCache> {
        self.pipeline_cache.as_ref()
    }

    pub(crate) fn raw_pipeline_cache(&self) -> Option<&wgpu::PipelineCache> {
        self.pipeline_cache
            .as_ref()
            .map(RendererPipelineCache::as_wgpu)
    }

    fn check_pipeline_cache_owner(&self, owner: &Arc<()>) -> Result<(), RenderError> {
        if Arc::ptr_eq(&self.id, owner) {
            Ok(())
        } else {
            Err(RenderError::ForeignPipelineCache)
        }
    }

    /// Creates a reusable preparation state for one independently rendered surface.
    pub fn create_pass_state(&self) -> UiPassState {
        UiPassState {
            renderer_id: Arc::clone(&self.id),
            frame_buffers: FrameBuffers::new(&self.device),
            paint_buffers: None,
            uniforms: Mutex::default(),
            geometry: Geometry::default(),
            resources: Vec::new(),
            revisions: ResourceRevisions::default(),
            pipeline_pins: [None, None],
            glyph_pins: Arc::default(),
            pins_released: false,
            glyph_ink: GlyphInkCache::default(),
            sandbox: None,
            backdrop: None,
            layers: None,
            sdr_surface: None,
            host_surface_debug_labels: false,
            prepared: None,
            last_stats: FrameStats::default(),
            hdr_white_scale: 1.0,
            hdr_headroom: None,
            target_encoding: ColorTransfer::Linear,
            glyph_display_transfer: DEFAULT_GLYPH_DISPLAY_TRANSFER,
        }
    }

    /// Creates independent budgets and texture residency for a restricted mount.
    /// Extract that mount into its own draw list and reuse the state for its presentation.
    pub fn create_sandbox_pass_state(&self, quota: SandboxRenderQuota) -> UiPassState {
        let mut state = self.create_pass_state();
        state.sandbox = Some(Box::new(SandboxPass::new(self, quota)));
        state
    }

    pub(crate) fn empty_glyph_atlas(&self) -> GlyphAtlas {
        GlyphAtlas::new(
            &self.textures_layout,
            &self.sdf_layout,
            &self.samplers[&TextureSamplerDesc::LINEAR].sampler,
        )
    }

    /// Tunes monochrome glyph coverage without reuploading glyphs or instances.
    /// Set this before recording, including [`Self::prepare_layers`].
    pub fn set_gamma(&mut self, gamma: GammaParams) {
        if gamma.is_valid() {
            self.gamma = gamma;
        }
    }

    /// Sets limits for the shared public glyph and vector mask atlas.
    pub fn set_glyph_atlas_budget(&mut self, budget: GlyphAtlasBudget) {
        self.atlas.lock().set_budget(budget);
    }

    /// Sets private text limits immediately. Restricted passes apply their tighter
    /// limits at the next prepare. Leased pages remain valid until released.
    pub fn set_private_glyph_atlas_budget(&mut self, budget: GlyphAtlasBudget) {
        let budget = GlyphAtlasBudget {
            max_page_extent: budget.max_page_extent.min(2048),
            distance_array_layers: budget.distance_array_layers.min(4),
            ..budget
        };
        self.private_glyph_budget = budget;
        if let Some(atlas) = &mut self.private_atlas {
            atlas.set_budget(budget);
        }
    }

    /// Returns the configured private text limits before sandbox restrictions.
    pub fn private_glyph_atlas_budget(&self) -> GlyphAtlasBudget {
        self.private_glyph_budget
    }

    /// Releases unpinned private pages oldest first until the byte target is met.
    /// Returns the number of pages released.
    pub fn trim_idle_private_glyph_pages(
        &mut self,
        min_idle_frames: u64,
        target_bytes: u64,
    ) -> usize {
        self.private_atlas.as_mut().map_or(0, |atlas| {
            atlas.trim_idle_pages(min_idle_frames, target_bytes)
        })
    }

    /// Clones the public cache handle for another surface on this device.
    pub fn glyph_cache(&self) -> SharedGlyphCache {
        self.atlas.clone()
    }
    /// Controls new public glyph and icon rasters per preparation. Cached tiles still draw.
    pub fn set_max_new_glyphs_per_frame(&mut self, maximum: std::num::NonZeroU32) {
        self.max_new_glyphs = maximum.get();
    }
    /// Releases idle dynamic pages in the shared public cache.
    pub fn trim_idle_glyph_pages(&self, min_idle_frames: u64, target_bytes: u64) -> usize {
        self.atlas.trim_idle_pages(min_idle_frames, target_bytes)
    }
    /// Registers an immutable public glyph page.
    pub fn mount_static_page(
        &self,
        desc: StaticGlyphPageDesc<'_>,
    ) -> Result<StaticPageHandle, RenderError> {
        self.atlas.mount_static_page(desc)
    }
    /// Stops new lookups from using a cooked page.
    pub fn unmount_static_page(&self, handle: StaticPageHandle) {
        self.atlas.unmount_static_page(handle);
    }

    /// Clears cached glyphs and invalidates prepare signatures.
    /// Previously prepared and recorded passes keep their pages.
    pub fn clear_glyph_atlas(&mut self) {
        self.atlas.clear();
        if let Some(atlas) = self.private_atlas.as_mut() {
            atlas.clear();
        }
    }

    /// Releases transient targets for these passes. On a memory warning, also evicts cached
    /// public and private glyphs. Passes from another renderer are ignored.
    pub fn purge_vram<'a>(
        &mut self,
        passes: impl IntoIterator<Item = &'a mut UiPassState>,
        memory_warning: bool,
    ) {
        for pass in passes {
            if Arc::ptr_eq(&pass.renderer_id, &self.id) {
                pass.purge_vram();
            }
        }
        if memory_warning {
            self.clear_glyph_atlas();
            self.reclaim_unused_glyph_pages();
        }
    }

    /// Releases atlas pages with no prepared or in-flight glyph tiles.
    /// Preparation also collects pages retired by a dropped pass, at the per-frame cap.
    pub fn reclaim_unused_glyph_pages(&mut self) -> usize {
        let private = self
            .private_atlas
            .as_mut()
            .map_or(0, |atlas| atlas.reclaim_unused_pages());
        self.atlas.lock().reclaim_unused_pages() + private
    }

    /// Counts resident pages in the shared public atlas.
    pub fn glyph_atlas_page_count(&self) -> usize {
        self.atlas.lock().page_count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn releasing_unprepared_or_purged_pins_keeps_recording_a_noop() {
        let (adapter, device, queue) = noop_device();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut state = renderer.create_pass_state();
        state.release_prepared_atlas_pins();
        assert!(!state.pins_released);
        renderer.check_recording_state(&state).unwrap();
        let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
        let surface = fret_render::UiSurface::Offscreen {
            width: 16.,
            height: 16.,
            scale_factor: 1.,
        };
        renderer
            .prepare(
                &mut state,
                &queue,
                &fret_render::DrawList::new(),
                target,
                surface,
            )
            .unwrap();
        state.release_prepared_atlas_pins();
        assert!(matches!(
            renderer.check_recording_state(&state),
            Err(RenderError::AtlasPinsReleased)
        ));
        state.purge_vram();
        state.release_prepared_atlas_pins();
        assert!(!state.pins_released);
        renderer.check_recording_state(&state).unwrap();
    }

    #[test]
    fn ortho_projection_maps_screen_corners_to_ndc() {
        let m = ortho_projection(800.0, 600.0);
        assert_eq!(m[3][0], -1.0);
        assert_eq!(m[3][1], 1.0);
        assert!((m[0][0] * 800.0 + m[3][0] - 1.0).abs() < 1e-6);
        assert!((m[1][1] * 600.0 + m[3][1] + 1.0).abs() < 1e-6);
    }

    #[test]
    fn instance_layout_matches_wgsl_vec4_stride() {
        use super::{
            clip::GpuClip,
            instances::{GlyphInstance, MaterialInstance},
            uniforms::Globals,
        };
        assert_eq!(size_of::<GlyphInstance>(), 48);
        assert_eq!(size_of::<MaterialInstance>(), 96);
        assert_eq!(std::mem::offset_of!(MaterialInstance, payload), 16);
        assert_eq!(std::mem::offset_of!(MaterialInstance, clip), 80);
        assert_eq!(size_of::<GpuClip>(), 112);
        assert_eq!(size_of::<Globals>(), 208);
        assert_eq!(std::mem::offset_of!(Globals, attachment_size), 136);
        assert_eq!(std::mem::offset_of!(Globals, local_transform), 64);
        assert_eq!(std::mem::offset_of!(Globals, flags), 152);
        assert_eq!(std::mem::offset_of!(Globals, gamma_ratios), 160);
        assert_eq!(std::mem::offset_of!(Globals, glyph_contrast), 176);
        assert_eq!(std::mem::offset_of!(Globals, time_seconds), 180);
        assert_eq!(std::mem::offset_of!(Globals, layer_origin_px), 184);
        assert_eq!(std::mem::offset_of!(Globals, crisp_edges), 192);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn rebuilt_device_rejects_previous_pipeline_cache_provenance() {
        let previous_owner = {
            let (adapter, device, _) = noop_device();
            let renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
            Arc::clone(&renderer.id)
        };
        let (adapter, device, _) = noop_device();
        let replacement = WgpuUiRenderer::new(&device, &adapter).unwrap();
        assert!(matches!(
            replacement.check_pipeline_cache_owner(&previous_owner),
            Err(RenderError::ForeignPipelineCache)
        ));
        assert!(replacement.pipeline_cache().is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pipeline_cache_requires_device_feature_and_same_renderer_provenance() {
        let (adapter, device, _) = noop_device();
        let mut renderer_a = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let renderer_b = WgpuUiRenderer::new(&device, &adapter).unwrap();
        assert!(renderer_a.pipeline_cache().is_none());
        let mut called = false;
        let cache = renderer_a.create_pipeline_cache(|_| {
            called = true;
            unreachable!("create must not run without Features::PIPELINE_CACHE")
        });
        assert!(cache.is_none());
        assert!(!called);
        assert!(renderer_a.set_pipeline_cache(None).is_ok());
        assert!(
            renderer_a
                .check_pipeline_cache_owner(&renderer_a.id)
                .is_ok()
        );
        assert!(matches!(
            renderer_a.check_pipeline_cache_owner(&renderer_b.id),
            Err(RenderError::ForeignPipelineCache)
        ));
    }
}
