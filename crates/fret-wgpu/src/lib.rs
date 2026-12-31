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
    FrameGlyphBudget, GlyphAtlasBudget, GlyphAtlasPressure, GlyphPriority, SharedGlyphCache,
    StaticGlyphEntry, StaticGlyphPageDesc, StaticPageHandle, StaticPageSource,
};
pub use batch::BatchBreak;
pub use fret_render::{AlphaMode, BatchBreakCounts, BatchBreakReason, ColorTransfer};
pub use readback::{AsyncReadbackQueue, ReadbackError, ReadbackTicket, Rgba8Readback};
#[cfg(feature = "vello")]
pub use renderer::VelloRingRecording;
pub use renderer::{
    BackdropCapabilities, BackdropSource, ExternalTextureDesc, ExternalTextureHandle, FrameStats,
    GammaParams, GlyphMaterialDesc, GlyphRunPaint, GpuAdmissionLimits, GpuAdmissionResource,
    InstanceUpload, LayerPrepass, LayerPrepassConfig, MaterialDesc, PassTargetKey, PrepareConfig,
    PrepareFallbackReason, PrepareReuseOutcome, RecordStats, RenderError, RenderSlotCall,
    RendererCapabilities, RendererPipelineCache, RendererRequirements, SandboxRenderQuota,
    SdrPresentationAlpha, StagedRecording, StagingUploadToken, TextureLease, TextureSamplerDesc,
    TextureTransaction, UiPassState, UiRenderPass, WgpuUiRenderer, ortho_projection,
};
pub use renderer::{
    GlyphPrewarmBudget, GlyphPrewarmRequest, GlyphWarmupProgress, RenderBudgetPreset,
};
pub use sprite::{SpriteUploadError, upload_srgb_sprite};
pub use staging::{
    DEFAULT_STAGING_CHUNK_SIZE, FrameRingUpload, STAGING_TEXTURE_ROW_ALIGNMENT, StagingError,
    StagingRing,
};
pub use studio_materials::register_quad_material;
pub use submission::submit_checked;
#[cfg(feature = "vello")]
pub use vello_layer::{
    VelloLayerError, VelloLayerFormat, VelloLayerId, VelloLayerOptions, VelloLayerRenderer,
    VelloPrepass, VelloStagedPrepass,
};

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
