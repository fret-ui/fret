//! Hostless, bring-your-own-`wgpu` renderer for Fret.
//!
//! Callers own `wgpu::Device`, `wgpu::Queue`, surfaces, and `wgpu::RenderPass`.
//! Built-in shaders are explicitly allowlisted in `BUILTIN_WGSL_MANIFEST` (`ADR-0022`).
//!
//! Use [PrepareConfig] to combine font resolution, scroll offsets, attachment sizing and
//! profiling with [WgpuUiRenderer::prepare_with], [WgpuUiRenderer::prepare_staged] or
//! [WgpuUiRenderer::prepare_ring]. [LayerPrepassConfig] sets the view and slot replay
//! for [WgpuUiRenderer::prepare_layers_with] and [WgpuUiRenderer::prepare_layers_ring].
//! [`UiPassState::batch_trace`] exposes each draw boundary as a [`BatchBreak`].

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod atlas;
mod batch;
pub mod debug_labels;
pub mod liquid_glass;
mod readback;
pub mod renderer;
mod sprite;
pub mod staging;
pub mod studio_materials;
mod submission;
#[cfg(all(feature = "test-support", not(target_arch = "wasm32")))]
#[doc(hidden)]
pub mod test_support;
#[cfg(feature = "vello")]
pub mod vello_layer;

pub use atlas::{
    AdmissionLimits, FrameGlyphBudget, GlyphAtlasBudget, GlyphAtlasPressure, GlyphPinHandle,
    GlyphPriority, SharedGlyphCache, StaticGlyphEntry, StaticGlyphPageDesc, StaticPageHandle,
    StaticPageSource, TextRenderPolicy,
};
pub use batch::BatchBreak;
pub use fret_render::{AlphaMode, BatchBreakCounts, BatchBreakReason, ColorTransfer};
pub use liquid_glass::{
    LIQUID_GLASS_FLAG_CAUSTIC_SHADOW, LIQUID_GLASS_MATERIAL, LIQUID_GLASS_MORPH_MATERIAL,
    LIQUID_GLASS_MORPH_MAX_SHAPES, LIQUID_GLASS_MORPH_WGSL, LIQUID_GLASS_SHADOW_PADDING,
    LIQUID_GLASS_WGSL, LiquidGlassCapsule, LiquidGlassMorphBinding, LiquidGlassMorphGroup,
    LiquidGlassParams, register_liquid_glass_material_for_frame,
    register_liquid_glass_morph_material_for_frame,
};
pub use readback::{AsyncReadbackQueue, ReadbackError, ReadbackTicket, Rgba8Readback};
#[cfg(feature = "vello")]
pub use renderer::VelloRingRecording;
pub use renderer::{
    BackdropCapabilities, BackdropSampling, BackdropSource, ExternalTextureDesc,
    ExternalTextureHandle, FrameStats, GammaParams, GlyphMaterialDesc, GlyphRunPaint,
    GpuAdmissionLimits, GpuAdmissionResource, InstanceUpload, LayerPrepass, LayerPrepassConfig,
    MaterialDesc, PassTargetKey, PrepareConfig, PrepareFallbackReason, PrepareReuseOutcome,
    PrepareSpan, QUAD_BACKDROP_SHADER_PRELUDE, QUAD_SHADER_PRELUDE, RecordStats, RenderError,
    RenderSlotCall, RendererCapabilities, RendererPipelineCache, RendererRequirements,
    SandboxRenderQuota, SdrPresentationAlpha, StagedRecording, StagingUploadToken, TextureLease,
    TextureSamplerDesc, TextureTransaction, UiPassState, UiRenderPass, WgpuUiRenderer,
    ortho_projection, prepare_span,
};
pub use renderer::{
    GlyphPrewarmBudget, GlyphPrewarmRequest, GlyphWarmupProgress, RenderBudgetPreset,
};
pub use sprite::{SpriteUploadError, upload_srgb_sprite};
pub use staging::{
    DEFAULT_STAGING_CHUNK_SIZE, FrameRingUpload, STAGING_TEXTURE_ROW_ALIGNMENT, StagingError,
    StagingRing,
};
pub use studio_materials::{register_quad_material, register_quad_material_for_frame};
pub use submission::{SubmissionReceipt, submit_checked};
#[cfg(feature = "vello")]
pub use vello_layer::{
    VelloLayerError, VelloLayerFormat, VelloLayerId, VelloLayerOptions, VelloLayerRenderer,
    VelloPrepass, VelloStagedPrepass,
};

/// Identifies a render pipeline being compiled during preparation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PipelineInfo {
    label: &'static str,
    vertex_entry: &'static str,
    fragment_entry: &'static str,
    target: PassTargetKey,
}

impl PipelineInfo {
    /// GPU debug label.
    pub fn label(self) -> &'static str {
        self.label
    }
    /// Vertex shader entry point.
    pub fn vertex_entry(self) -> &'static str {
        self.vertex_entry
    }
    /// Fragment shader entry point.
    pub fn fragment_entry(self) -> &'static str {
        self.fragment_entry
    }
    /// Attachment and depth state for this pipeline.
    pub fn target(self) -> PassTargetKey {
        self.target
    }
}

/// Optional synchronous notifications for measuring native GPU startup in the host.
/// Callbacks may overlap across compilation threads. Each span starts and ends
/// on the same thread. Callbacks must not re-enter the runtime.
pub trait GpuStartupObserver: std::fmt::Debug + Send + Sync + std::panic::RefUnwindSafe {
    /// Identifies the actual composition format after surface conversion.
    fn prepare_target(&self, _target: PassTargetKey) {}
    /// Starts one cold pipeline span, paired with prepare_finished even on unwind.
    fn pipeline_started(&self, _info: PipelineInfo) {
        self.prepare_started(PrepareStage::Pipeline);
    }
    /// Starts a nested operation during preparation.
    fn prepare_started(&self, _stage: PrepareStage) {}
    /// Ends the most recently started operation, including on early return.
    fn prepare_finished(&self) {}
    /// The device is available and renderer construction is about to begin.
    fn renderer_started(&self);
    /// The first window command buffer is ready for queue submission.
    fn submit_started(&self);
    /// The first window queue submission has returned.
    fn submit_finished(&self);
}

/// Work performed inside a traced prepare. Child spans are exclusive of parent time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PrepareStage {
    /// Built-in shader module creation.
    ShaderModule,
    /// Render pipeline creation, including layer and presentation pipelines.
    Pipeline,
    /// Geometry collection and instance packing.
    Geometry,
    /// Font resolution and glyph run processing, including rasterization.
    Glyph,
    /// Texture, atlas, instance or paint staging.
    Upload,
}

/// Atlas encoding for transformed and world-space outline glyphs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum DistanceFieldMode {
    /// Single-channel signed distance stored in one byte per texel.
    #[default]
    Sdf,
    /// Edge-colored RGB distance and true signed distance in alpha, stored in four bytes per texel.
    Mtsdf,
}

#[doc(hidden)]
mod public_boundary_contracts {
    //! The draw boundary type is exposed at the crate root.
    //!
    //! ```compile_fail,E0603
    //! use fret_wgpu::batch::BatchBreak;
    //! ```
}
