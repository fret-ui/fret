//! Prepare signatures, uploads, and pipeline resource resolution.

use std::{
    cell::Cell,
    num::NonZeroU64,
    sync::{Arc, PoisonError},
};

use crate::{
    FrameRingUpload,
    atlas::{AtlasRasterSource, GlyphAtlas, GlyphMissHandler},
    batch::BatchBreak,
};
use fret_render::{
    BlendMode, DrawCmd, DrawList, FontResolver, MaterialId, ProfileGuard, ProfileSpan,
    ProfilerSink, Rect, TextureId, UiSurface,
};

use super::{
    BatchKey, BatchResources, Bounds, ClipState, Draw, DrawPipeline, FrameStats, Geometry,
    IDENTITY, LayerPrepass, LayerPrepassConfig, Matrix, PassTargetKey, PrepareFallbackReason,
    PrepareReuseOutcome, PrepareSignature, PreparedOp, PreparedPass, RenderError,
    ResourceRevisions, UiPassState, UsedPipelines, WgpuUiRenderer,
    geometry::{quad_gradient, quad_pipeline},
    indexed_paint::{IndexedPaint, PaintUploads},
    instances::{
        QuadInstance, SCROLL_OVERSCAN, ScrollGroup, incremental_upload, split_scroll_pixels,
    },
    layers::PixelRegion,
    pixel_area, quad_style,
    resources::{FrameBuffers, ScrollCoverageQuad},
    snap::{pure_translation_xy, screen_snap, snap_translated_rect},
};

type ScrollOffsets<'a> = &'a [(usize, [f32; 2])];

#[derive(Debug, Default, Clone, Copy)]
struct GlyphOptions {
    mode: crate::DistanceFieldMode,
    text_mode: fret_render::TextRenderMode,
    priority: crate::GlyphPriority,
    provisional: bool,
}

/// An override for a text run at a zero-based DrawList command index.
/// Vector icon commands cannot take text paint overrides.
/// Supply entries in strictly increasing command order. Shadow and glow use
/// the run color, so an offset shadow run can precede stroke and fill runs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct GlyphRunPaint {
    /// Index in DrawList::commands().
    pub command: usize,
    /// Optional override of the command and preparation text modes.
    pub mode: Option<fret_render::TextRenderMode>,
    /// Effect radii, gradient and managed material inputs.
    pub paint: fret_render::GlyphPaintRecord,
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub(super) struct FrameStyle {
    pub time_seconds: f32,
    pub gamma: Option<super::GammaParams>,
    pub transfer: Option<fret_render::ColorTransfer>,
    pub crisp_edges: bool,
    pub prefer_sdr_layers: bool,
}

#[derive(Clone, Copy)]
pub(super) enum StartupObserver<'a> {
    Borrowed(&'a dyn crate::GpuStartupObserver),
    Shared(&'a Arc<dyn crate::GpuStartupObserver>),
}

impl<'a> StartupObserver<'a> {
    pub(super) fn get(self) -> &'a dyn crate::GpuStartupObserver {
        match self {
            Self::Borrowed(observer) => observer,
            Self::Shared(observer) => observer.as_ref(),
        }
    }
}

/// Borrowed inputs shared by queued, belt and ring preparation.
/// By default, preparation uses cached glyphs and derives the extent from the surface.
#[must_use]
pub struct PrepareConfig<'a> {
    startup_observer: Option<StartupObserver<'a>>,
    fonts: Option<&'a dyn FontResolver>,
    on_glyph_miss: GlyphMissHandler,
    glyphs: GlyphOptions,
    runs: Option<Arc<[GlyphRunPaint]>>,
    style: FrameStyle,
    scroll_offsets: ScrollOffsets<'a>,
    attachment_extent: Option<[u32; 2]>,
    profiler: Option<&'a mut dyn ProfilerSink>,
}

impl Default for PrepareConfig<'_> {
    fn default() -> Self {
        Self {
            startup_observer: None,
            fonts: None,
            on_glyph_miss: GlyphAtlas::missing_font_only,
            glyphs: GlyphOptions::default(),
            runs: None,
            style: FrameStyle::default(),
            scroll_offsets: &[],
            attachment_extent: None,
            profiler: None,
        }
    }
}

struct PrepareInputs<'a> {
    startup_observer: Option<StartupObserver<'a>>,
    fonts: Option<&'a dyn FontResolver>,
    on_glyph_miss: GlyphMissHandler,
    glyphs: GlyphOptions,
    runs: Option<Arc<[GlyphRunPaint]>>,
    style: FrameStyle,
    scroll_offsets: ScrollOffsets<'a>,
    attachment_extent: Option<[u32; 2]>,
}

impl std::fmt::Debug for PrepareConfig<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrepareConfig")
            .field("startup_observer", &self.startup_observer.is_some())
            .field("fonts", &self.fonts.is_some())
            .field("glyphs", &self.glyphs)
            .field("runs", &self.runs)
            .field("style", &self.style)
            .field("scroll_offsets", &self.scroll_offsets.len())
            .field("attachment_extent", &self.attachment_extent)
            .field("profiler", &self.profiler.is_some())
            .finish()
    }
}

impl<'a> PrepareConfig<'a> {
    /// Uses the default frame inputs.
    pub fn new() -> Self {
        Self::default()
    }

    pub(super) const fn frame_style(&self) -> FrameStyle {
        self.style
    }

    fn enter_prepare(self) -> (PrepareInputs<'a>, ProfileGuard<'a>) {
        let Self {
            startup_observer,
            fonts,
            on_glyph_miss,
            glyphs,
            runs,
            style,
            scroll_offsets,
            attachment_extent,
            profiler,
        } = self;
        let inputs = PrepareInputs {
            startup_observer,
            fonts,
            on_glyph_miss,
            glyphs,
            runs,
            style,
            scroll_offsets,
            attachment_extent,
        };
        (inputs, ProfileGuard::new(profiler, ProfileSpan::Prepare))
    }

    // Reborrow the mutable trait object at the shorter lifetime of a builder input.
    fn shorten<'b>(self) -> PrepareConfig<'b>
    where
        'a: 'b,
    {
        PrepareConfig {
            startup_observer: self.startup_observer,
            fonts: self.fonts,
            on_glyph_miss: self.on_glyph_miss,
            glyphs: self.glyphs,
            runs: self.runs,
            style: self.style,
            scroll_offsets: self.scroll_offsets,
            attachment_extent: self.attachment_extent,
            profiler: self.profiler.map(|sink| sink as &mut dyn ProfilerSink),
        }
    }

    /// Observes this preparation on the caller thread, including shader creation and uploads.
    /// Use [`Self::with_shared_startup_observer`] to observe parallel compilation.
    pub fn with_startup_observer<'b>(
        self,
        observer: &'b dyn crate::GpuStartupObserver,
    ) -> PrepareConfig<'b>
    where
        'a: 'b,
    {
        PrepareConfig {
            startup_observer: Some(StartupObserver::Borrowed(observer)),
            ..self.shorten()
        }
    }

    /// Observes this preparation including native compilation workers. All callbacks
    /// finish before preparation returns, including when a callback unwinds.
    pub fn with_shared_startup_observer<'b>(
        self,
        observer: &'b Arc<dyn crate::GpuStartupObserver>,
    ) -> PrepareConfig<'b>
    where
        'a: 'b,
    {
        PrepareConfig {
            startup_observer: Some(StartupObserver::Shared(observer)),
            ..self.shorten()
        }
    }

    /// Sets a sorted sparse table shared with the prepared frame.
    pub fn with_glyph_runs(mut self, runs: impl Into<Arc<[GlyphRunPaint]>>) -> Self {
        self.runs = Some(runs.into());
        self
    }
    /// Injects the host animation clock. Defaults to zero.
    pub fn with_time_seconds(mut self, seconds: f32) -> Self {
        self.style.time_seconds = if seconds.is_finite() { seconds } else { 0.0 };
        self
    }
    /// Overrides renderer calibration for this pass.
    pub fn with_gamma(mut self, gamma: super::GammaParams) -> Self {
        self.style.gamma = gamma.is_valid().then_some(gamma);
        self
    }
    /// Overrides the glyph display transfer for this pass.
    pub fn with_glyph_display_transfer(mut self, transfer: fret_render::ColorTransfer) -> Self {
        self.style.transfer = Some(transfer);
        self
    }
    /// Chooses 4-byte sRGB intermediates for SDR content.
    pub fn with_prefer_sdr_layers(mut self, prefer: bool) -> Self {
        self.style.prefer_sdr_layers = prefer;
        self
    }
    /// Disables 1px anti-aliasing fringes on rounded shapes, borders, lines, and clips.
    pub fn with_crisp_edges(mut self, enabled: bool) -> Self {
        self.style.crisp_edges = enabled;
        self
    }
    /// Applies the preset's layer preference. Explicit choices may follow.
    pub fn with_budget_preset(self, preset: super::RenderBudgetPreset) -> Self {
        self.with_prefer_sdr_layers(preset == super::RenderBudgetPreset::Compact)
    }

    /// Sets the default distance encoding for automatically projected runs.
    pub fn with_distance_field_mode(mut self, mode: crate::DistanceFieldMode) -> Self {
        self.glyphs.mode = mode;
        self
    }
    /// Sets the default representation for automatic text runs.
    pub fn with_text_render_mode(mut self, mode: fret_render::TextRenderMode) -> Self {
        self.glyphs.text_mode = mode;
        self
    }
    /// Selects a ceiling in the shared frame budget.
    pub fn with_glyph_priority(mut self, priority: crate::GlyphPriority) -> Self {
        self.glyphs.priority = priority;
        self
    }
    /// Draws provisional coverage while vector work is deferred.
    pub fn with_allow_provisional_coverage(mut self, enabled: bool) -> Self {
        self.glyphs.provisional = enabled;
        self
    }

    /// Resolves atlas misses within the draw list's [font scope](DrawList::font_scope).
    pub fn with_fonts<'b>(self, fonts: &'b dyn FontResolver) -> PrepareConfig<'b>
    where
        'a: 'b,
    {
        PrepareConfig {
            fonts: Some(fonts),
            on_glyph_miss: GlyphAtlas::rasterize_miss,
            ..self.shorten()
        }
    }

    /// Supplies each anchored push-transform command index and its current logical
    /// translation for an overscanned screen list. Omit for a visible fallback list.
    pub fn with_scroll_offsets<'b>(self, offsets: &'b [(usize, [f32; 2])]) -> PrepareConfig<'b>
    where
        'a: 'b,
    {
        PrepareConfig {
            scroll_offsets: offsets,
            ..self.shorten()
        }
    }

    /// Sets the exact physical attachment size to avoid fractional-scale rounding.
    /// Sandboxed world-space surfaces cannot use an explicit attachment extent.
    pub fn with_attachment_extent(mut self, extent: [u32; 2]) -> Self {
        self.attachment_extent = Some(extent);
        self
    }

    /// Reports a balanced [prepare span](ProfileSpan::Prepare), including on error.
    pub fn with_profiler<'b>(self, profiler: &'b mut dyn ProfilerSink) -> PrepareConfig<'b>
    where
        'a: 'b,
    {
        PrepareConfig {
            profiler: Some(profiler),
            ..self.shorten()
        }
    }
}

/// Reusable staging resources owned by the caller.
/// Finish the belt before submitting the encoder and recall it after submission.
#[derive(Debug)]
pub struct InstanceUpload<'a> {
    queue: &'a wgpu::Queue,
    encoder: &'a mut wgpu::CommandEncoder,
    belt: &'a mut wgpu::util::StagingBelt,
}

impl<'a> InstanceUpload<'a> {
    /// Borrows the caller's queue, encoder, and staging belt for instance uploads.
    #[must_use]
    pub const fn new(
        queue: &'a wgpu::Queue,
        encoder: &'a mut wgpu::CommandEncoder,
        belt: &'a mut wgpu::util::StagingBelt,
    ) -> Self {
        Self {
            queue,
            encoder,
            belt,
        }
    }

    /// Queue used for atlas and other frame uploads.
    pub fn queue(&self) -> &'a wgpu::Queue {
        self.queue
    }

    /// Encoder receiving the instance buffer copies.
    pub fn encoder(&self) -> &wgpu::CommandEncoder {
        self.encoder
    }

    /// Borrows the encoder to record additional commands.
    pub fn encoder_mut(&mut self) -> &mut wgpu::CommandEncoder {
        self.encoder
    }

    /// Staging belt providing the memory for those copies.
    pub fn belt(&self) -> &wgpu::util::StagingBelt {
        self.belt
    }

    /// Borrows the staging belt for additional uploads.
    pub fn belt_mut(&mut self) -> &mut wgpu::util::StagingBelt {
        self.belt
    }

    /// Returns the original queue, encoder, and belt references together.
    pub fn into_parts(
        self,
    ) -> (
        &'a wgpu::Queue,
        &'a mut wgpu::CommandEncoder,
        &'a mut wgpu::util::StagingBelt,
    ) {
        (self.queue, self.encoder, self.belt)
    }
}

/// A prepared frame awaiting acknowledgement of its staging submission.
/// Confirm only after checking that the encoder was accepted, for example with
/// [`crate::submit_checked`]. Dropping or aborting a frame token leaves it dirty for retry.
#[derive(Debug)]
#[must_use = "submit the upload encoder and acknowledge its submission"]
pub struct StagingUploadToken<'a> {
    state: &'a mut UiPassState,
    paint_uploads: PaintUploads,
    ring: Option<RingPreparation<'a>>,
    kind: Option<StagedUpload>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StagedUpload {
    Belt,
    Ring,
    ExtraView,
}

#[derive(Debug)]
struct RingPreparation<'a> {
    renderer: &'a mut WgpuUiRenderer,
    atlas_staged: bool,
    recording: bool,
}

/// Recording access to a frame whose uploads are in the current encoder.
///
/// ```compile_fail
/// use fret_wgpu::{StagedRecording, UiPassState};
/// fn exchange(recording: StagedRecording<'_>, spare: &mut UiPassState) {
///     std::mem::swap(recording.state(), spare);
/// }
/// ```
#[derive(Debug)]
pub struct StagedRecording<'state> {
    state: &'state mut UiPassState,
}

impl<'state> StagedRecording<'state> {
    /// Borrows the staged frame for recording into the upload encoder.
    pub fn state(&self) -> &UiPassState {
        self.state
    }

    /// Stages compositing work for this frame and returns its submission token.
    pub fn prepare_layers_ring(
        self,
        renderer: &WgpuUiRenderer,
        upload: FrameRingUpload<'_>,
        config: LayerPrepassConfig<'_>,
    ) -> Result<LayerPrepass<'state>, RenderError> {
        renderer.prepare_layers_ring(self.state, upload, config)
    }
}

/// Scoped renderer access while Vello texture changes await submission.
///
/// ```compile_fail,E0596
/// use fret_wgpu::{VelloRingRecording, WgpuUiRenderer};
/// fn exchange(recording: &mut VelloRingRecording<'_>, spare: &mut WgpuUiRenderer) {
///     std::mem::swap(&mut **recording, spare);
/// }
/// ```
#[cfg(feature = "vello")]
#[derive(Debug)]
pub struct VelloRingRecording<'renderer> {
    renderer: &'renderer mut WgpuUiRenderer,
}

#[cfg(feature = "vello")]
impl VelloRingRecording<'_> {
    pub(super) fn new(renderer: &mut WgpuUiRenderer) -> VelloRingRecording<'_> {
        VelloRingRecording { renderer }
    }

    /// Stages the UI draw list using the current producer views and upload ring.
    pub fn prepare_with_ring<'state>(
        &'state mut self,
        state: &'state mut UiPassState,
        list: &DrawList,
        target: PassTargetKey,
        surface: UiSurface,
        fonts: &impl FontResolver,
        upload: FrameRingUpload<'_>,
    ) -> Result<StagingUploadToken<'state>, RenderError> {
        let config = PrepareConfig::new().with_fonts(fonts);
        self.prepare_ring(state, list, target, surface, upload, config)
    }

    /// Stages a configured frame using the current Vello producer views.
    pub fn prepare_ring<'state>(
        &'state mut self,
        state: &'state mut UiPassState,
        list: &DrawList,
        target: PassTargetKey,
        surface: UiSurface,
        upload: FrameRingUpload<'_>,
        config: PrepareConfig<'_>,
    ) -> Result<StagingUploadToken<'state>, RenderError> {
        self.renderer
            .prepare_ring(state, list, target, surface, upload, config)
    }

    /// Stages updates to texture IDs outside the active Vello producer batch.
    pub fn texture_transaction(&mut self) -> super::TextureTransaction<'_> {
        self.renderer.texture_transaction()
    }

    /// Registers a texture outside the active Vello producer batch.
    pub fn register_external_texture(
        &mut self,
        id: TextureId,
        desc: super::ExternalTextureDesc,
    ) -> Result<(), RenderError> {
        self.renderer.register_external_texture(id, desc)
    }

    /// Awaits validation of a replacement texture outside the active Vello producer batch.
    pub async fn update_external_texture_async(
        &mut self,
        id: TextureId,
        desc: super::ExternalTextureDesc,
    ) -> Result<bool, RenderError> {
        self.renderer.update_external_texture_async(id, desc).await
    }

    /// Removes a texture outside the active Vello producer batch.
    #[must_use]
    pub fn unregister_external_texture(&mut self, id: TextureId) -> bool {
        self.renderer.unregister_external_texture(id)
    }
}

#[cfg(feature = "vello")]
impl std::ops::Deref for VelloRingRecording<'_> {
    type Target = WgpuUiRenderer;

    fn deref(&self) -> &Self::Target {
        self.renderer
    }
}

impl StagingUploadToken<'_> {
    /// Returns preparation statistics for the staged frame.
    pub fn stats(&self) -> FrameStats {
        self.state.last_stats()
    }

    /// Whether preparation reused the whole prepared draw stream.
    pub fn reused_prepare(&self) -> bool {
        self.prepare_reuse_outcome() == Some(PrepareReuseOutcome::Hit)
    }

    /// Reports whether prepare reused the whole draw stream and why it rebuilt on a miss.
    pub fn prepare_reuse_outcome(&self) -> Option<PrepareReuseOutcome> {
        self.state.prepare_reuse_outcome()
    }

    /// Visits batch boundaries in draw order. Private text frames omit the trace.
    pub fn batch_trace(&self) -> impl Iterator<Item = BatchBreak> + '_ {
        self.state.batch_trace()
    }

    /// Records draws after their ring uploads in the same encoder, then submits it.
    /// The callback must finish the ring before submission and return a receipt only
    /// after checking acceptance. Discard the encoder on any recording error.
    /// Returning `None` or an error leaves the prepared state dirty for retry.
    pub fn submit_with_recording<E: From<RenderError>>(
        mut self,
        record_and_submit: impl FnOnce(
            &WgpuUiRenderer,
            StagedRecording<'_>,
        ) -> Result<Option<crate::SubmissionReceipt>, E>,
    ) -> Result<Option<crate::SubmissionReceipt>, E> {
        let (renderer, recording) = self.begin_recording()?;
        let submission = record_and_submit(renderer, recording)?;
        if let Some(receipt) = &submission {
            self.submitted(receipt);
        }
        Ok(submission)
    }

    /// Records draws in the upload encoder and awaits submission acceptance on browser WebGPU.
    /// Returning `None`, returning an error, or canceling the future leaves the state dirty.
    pub async fn submit_with_recording_async<E: From<RenderError>>(
        mut self,
        record_and_submit: impl AsyncFnOnce(
            &WgpuUiRenderer,
            StagedRecording<'_>,
        ) -> Result<Option<crate::SubmissionReceipt>, E>,
    ) -> Result<Option<crate::SubmissionReceipt>, E> {
        let (renderer, recording) = self.begin_recording()?;
        let submission = record_and_submit(renderer, recording).await?;
        if let Some(receipt) = &submission {
            self.submitted(receipt);
        }
        Ok(submission)
    }

    fn begin_recording(&mut self) -> Result<(&WgpuUiRenderer, StagedRecording<'_>), RenderError> {
        let ring = self.ring.as_mut().ok_or(RenderError::RingUploadRequired)?;
        ring.recording = true;
        // Only the recording callback can see these views until acceptance.
        self.state
            .uniforms
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .submit_views();
        if let Some(frame) = &mut self.state.prepared {
            frame.awaiting_staging_submission = false;
        }
        Ok((ring.renderer, StagedRecording { state: self.state }))
    }

    /// Acknowledges an accepted submission. The caller must check submission errors
    /// first. A `SubmissionReceipt` obtained from raw `Queue::submit` alone does not
    /// prove acceptance.
    pub fn submitted(self, _receipt: &crate::SubmissionReceipt) {
        self.confirm_submitted();
    }

    /// Publishes the staged uploads after the caller has verified submission acceptance.
    pub fn confirm_submitted(mut self) {
        std::mem::take(&mut self.paint_uploads).submitted(&mut self.state.paint_buffers);
        if let Some(ring) = self.ring.as_mut().filter(|ring| ring.atlas_staged) {
            if let Some(sandbox) = self.state.sandbox.as_deref_mut() {
                sandbox.public.uploads_submitted();
                if let Some(private) = &mut sandbox.private {
                    private.uploads_submitted();
                }
            } else {
                if let Some(serial) = self
                    .state
                    .prepared
                    .as_ref()
                    .and_then(|f| f.shared_upload_serial)
                {
                    ring.renderer.atlas.lock().confirm_uploads_through(serial);
                }
                if let Some(private) = &mut ring.renderer.private_atlas {
                    private.uploads_submitted();
                }
            }
        }
        if matches!(
            self.kind.take(),
            Some(StagedUpload::Ring | StagedUpload::ExtraView)
        ) {
            self.state
                .uniforms
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner)
                .submit_views();
        }
        if let Some(frame) = &mut self.state.prepared {
            frame.awaiting_staging_submission = false;
        }
    }

    /// Rejects this upload. Discard its encoder if it was never submitted.
    pub fn abort(self) {}
}

impl Drop for StagingUploadToken<'_> {
    fn drop(&mut self) {
        if let Some(kind) = self.kind {
            if kind != StagedUpload::Belt {
                let uniforms = self
                    .state
                    .uniforms
                    .get_mut()
                    .unwrap_or_else(PoisonError::into_inner);
                if self.ring.as_ref().is_some_and(|ring| ring.recording) {
                    uniforms.begin_views();
                    uniforms.finish_views();
                } else {
                    uniforms.discard_pending_views();
                }
            }
            if kind != StagedUpload::ExtraView {
                self.state.clear_glyph_pins();
            }
            if let Some(frame) = &mut self.state.prepared {
                frame.awaiting_staging_submission = kind != StagedUpload::ExtraView;
            }
        }
    }
}

enum PrepareUploads<'a> {
    Queued(&'a wgpu::Queue),
    Belt(InstanceUpload<'a>),
    Ring {
        upload: FrameRingUpload<'a>,
        atlas_staged: bool,
    },
}

impl PrepareUploads<'_> {
    fn queue(&self) -> Option<&wgpu::Queue> {
        match self {
            Self::Queued(queue) => Some(queue),
            Self::Belt(upload) => Some(upload.queue()),
            Self::Ring { .. } => None,
        }
    }

    fn buffer(
        &mut self,
        buffer: &wgpu::Buffer,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), RenderError> {
        let size = NonZeroU64::new(bytes.len() as u64).ok_or(RenderError::InstanceUploadFailed)?;
        match self {
            Self::Queued(queue) => queue
                .write_buffer_with(buffer, offset, size)
                .ok_or(RenderError::InstanceUploadFailed)?
                .slice(..)
                .copy_from_slice(bytes),
            Self::Belt(upload) => upload
                .belt
                .write_buffer(upload.encoder, buffer, offset, size)
                .slice(..)
                .copy_from_slice(bytes),
            Self::Ring { upload, .. } => {
                let (encoder, ring) = upload.parts_mut();
                ring.copy_buffer(encoder, buffer, offset, bytes)?
            }
        }
        Ok(())
    }

    fn atlas(
        &mut self,
        device: &wgpu::Device,
        atlas: &mut GlyphAtlas,
    ) -> Result<(u64, u32), RenderError> {
        if let Self::Ring {
            upload,
            atlas_staged,
        } = self
        {
            let (encoder, ring) = upload.parts_mut();
            let stats = atlas.stage_uploads(device, |texture, extent, _, bytes| {
                ring.copy_texture(encoder, texture, extent, bytes)?;
                Ok(())
            })?;
            *atlas_staged |= stats.0 != 0;
            Ok(stats)
        } else if let Some(queue) = self.queue() {
            atlas.flush_with_stats(device, queue)
        } else {
            Err(RenderError::InstanceUploadFailed)
        }
    }
}

pub(super) fn validated_viewport(surface: UiSurface) -> Option<[f32; 2]> {
    let (width, height) = surface.logical_size();
    let scale = surface.scale_factor();
    let world_scale = match surface {
        UiSurface::WorldSpace3D {
            pixels_per_unit, ..
        } => pixels_per_unit,
        _ => 1.0,
    };
    let viewport = [width * scale, height * scale];
    [width, height, scale, world_scale]
        .into_iter()
        .chain(viewport)
        .all(|value| value.is_finite() && value > 0.0)
        .then_some(viewport)
}

impl Geometry {
    pub(super) fn mark_glyph_pipeline(
        &self,
        used: &mut UsedPipelines,
        batch: &crate::batch::Batch,
        distance: bool,
        world_space: bool,
    ) {
        if distance {
            used.mark(UsedPipelines::DISTANCE_GLYPH);
        } else if world_space {
            used.mark(UsedPipelines::GLYPH);
        } else if !used.has(UsedPipelines::GLYPH) {
            used.mark(
                self.instances
                    .raster_kind(batch, &self.batcher, &self.gpu_clips),
            );
        }
    }

    fn reads_destination(&self) -> bool {
        self.layers.draws.iter().any(|layer| {
            layer.pixels.is_some()
                && (layer.blend_mode.reads_destination() || layer.effect.is_spatial())
        })
    }
}

impl WgpuUiRenderer {
    /// Compatibility entry point for native callbacks that take a mutable renderer.
    /// The texture transaction retains its original registry even if the callback moves
    /// the renderer. Use [`Self::submit_ring_with_vello_recording`] for scoped access.
    #[cfg(feature = "vello")]
    pub fn submit_ring_with_vello<T, E>(
        &mut self,
        prepass: crate::VelloPrepass<'_>,
        frame: impl FnOnce(&mut Self) -> Result<Option<(crate::SubmissionReceipt, T)>, E>,
    ) -> Result<Option<T>, E>
    where
        E: From<crate::VelloLayerError>,
    {
        self.submit_ring_with_vello_recording(prepass, |recording| frame(recording.renderer))
    }

    /// Uses the final views from a Vello producer prepass in a combined ring submission.
    /// Pass the same encoder used by the producer. The callback returns the accepted receipt
    /// with its result, or discards the encoder and returns `None` or an error.
    /// While recording, texture IDs in the producer batch can be sampled but cannot be changed
    /// or removed. Update these IDs in the Vello prepass before opening the submission.
    /// Use [`Self::submit_ring_with_vello_async`] on browser WebGPU.
    #[cfg(feature = "vello")]
    pub fn submit_ring_with_vello_recording<T, E>(
        &mut self,
        prepass: crate::VelloPrepass<'_>,
        frame: impl FnOnce(VelloRingRecording<'_>) -> Result<Option<(crate::SubmissionReceipt, T)>, E>,
    ) -> Result<Option<T>, E>
    where
        E: From<crate::VelloLayerError>,
    {
        let mut textures = self.texture_transaction();
        textures.keep_ring_registry();
        let prepass = prepass.stage_registry(|id, desc| textures.stage(TextureId(id.0), desc))?;
        let renderer = textures
            .ring_renderer(prepass.pending_ids().map(|id| TextureId(id.0)))
            .map_err(crate::VelloLayerError::from)?;
        let Some((receipt, output)) = frame(renderer)? else {
            return Ok(None);
        };
        textures
            .submitted(&receipt)
            .map_err(crate::VelloLayerError::from)?;
        prepass.submitted(&receipt);
        Ok(Some(output))
    }

    /// Awaits validation of all Vello texture changes before recording the combined frame.
    /// The callback can await submission validation before returning the accepted receipt.
    /// The same texture mutation rules as [`Self::submit_ring_with_vello_recording`] apply.
    #[cfg(feature = "vello")]
    pub async fn submit_ring_with_vello_async<T, E>(
        &mut self,
        prepass: crate::VelloPrepass<'_>,
        frame: impl AsyncFnOnce(
            VelloRingRecording<'_>,
        ) -> Result<Option<(crate::SubmissionReceipt, T)>, E>,
    ) -> Result<Option<T>, E>
    where
        E: From<crate::VelloLayerError>,
    {
        let mut textures = self.texture_transaction();
        let prepass = prepass
            .stage_registry_async(async |id, desc| {
                textures.stage_async(TextureId(id.0), desc).await
            })
            .await?;
        let renderer = textures
            .ring_renderer(prepass.pending_ids().map(|id| TextureId(id.0)))
            .map_err(crate::VelloLayerError::from)?;
        let Some((receipt, output)) = frame(renderer).await? else {
            return Ok(None);
        };
        textures
            .submitted(&receipt)
            .map_err(crate::VelloLayerError::from)?;
        prepass.submitted(&receipt);
        Ok(Some(output))
    }

    /// Prepares one frame using already cached glyphs, if any.
    pub fn prepare(
        &mut self,
        state: &mut UiPassState,
        queue: &wgpu::Queue,
        draw_list: &DrawList,
        target: PassTargetKey,
        surface: UiSurface,
    ) -> Result<FrameStats, RenderError> {
        let config = PrepareConfig::new();
        self.prepare_with(state, queue, draw_list, target, surface, config)
    }

    /// Prepares a frame, querying the caller's font cache on glyph atlas misses.
    /// Each local font ID identifies a face, variations, and synthesis within the draw list's
    /// [`DrawList::font_scope`]. Re-extract the list after changing its font database.
    pub fn prepare_with_resolver(
        &mut self,
        state: &mut UiPassState,
        queue: &wgpu::Queue,
        draw_list: &DrawList,
        target: PassTargetKey,
        surface: UiSurface,
        fonts: &impl FontResolver,
    ) -> Result<FrameStats, RenderError> {
        let config = PrepareConfig::new().with_fonts(fonts);
        self.prepare_with(state, queue, draw_list, target, surface, config)
    }

    /// Prepares a frame with queue writes. Inspect [batch boundaries](UiPassState::batch_trace)
    /// on the pass state after preparation succeeds.
    pub fn prepare_with(
        &mut self,
        state: &mut UiPassState,
        queue: &wgpu::Queue,
        draw_list: &DrawList,
        target: PassTargetKey,
        surface: UiSurface,
        config: PrepareConfig<'_>,
    ) -> Result<FrameStats, RenderError> {
        let (inputs, _guard) = config.enter_prepare();
        let (stats, paint_uploads) = self.prepare_frame(
            state,
            draw_list,
            target,
            surface,
            inputs,
            &mut PrepareUploads::Queued(queue),
        )?;
        paint_uploads.submitted(&mut state.paint_buffers);
        Ok(stats)
    }

    /// Records instance uploads into the caller's staging belt and encoder.
    /// Submit that encoder and call [StagingUploadToken::submitted] before recording a draw.
    pub fn prepare_staged<'state>(
        &mut self,
        state: &'state mut UiPassState,
        draw_list: &DrawList,
        target: PassTargetKey,
        surface: UiSurface,
        upload: InstanceUpload<'_>,
        config: PrepareConfig<'_>,
    ) -> Result<StagingUploadToken<'state>, RenderError> {
        let (inputs, _guard) = config.enter_prepare();
        let (stats, paint_uploads) = self.prepare_frame(
            state,
            draw_list,
            target,
            surface,
            inputs,
            &mut PrepareUploads::Belt(upload),
        )?;
        let awaiting_submission = stats.instance_upload_bytes != 0;
        if let Some(frame) = &mut state.prepared {
            frame.awaiting_staging_submission = awaiting_submission;
        }
        Ok(StagingUploadToken {
            state,
            paint_uploads,
            ring: None,
            kind: awaiting_submission.then_some(StagedUpload::Belt),
        })
    }

    /// Prepares instance, clip, indexed paint, atlas and screen uniform uploads using only the ring.
    /// Finish the ring on this encoder, submit it, and acknowledge the token before recording,
    /// or use [`StagingUploadToken::submit_with_recording`] for a combined submission.
    /// For a different viewport or projection use [`Self::stage_view_with_ring`]. For backdrop
    /// prepasses use [`Self::prepare_layers_with_ring`] after acknowledging the upload.
    pub fn prepare_with_ring<'state>(
        &'state mut self,
        state: &'state mut UiPassState,
        draw_list: &DrawList,
        target: PassTargetKey,
        surface: UiSurface,
        fonts: &impl FontResolver,
        upload: FrameRingUpload<'_>,
    ) -> Result<StagingUploadToken<'state>, RenderError> {
        let config = PrepareConfig::new().with_fonts(fonts);
        self.prepare_ring(state, draw_list, target, surface, upload, config)
    }

    /// Stages a configured frame in an open ring. Finish the ring before submission
    /// and acknowledge the token, or use [StagingUploadToken::submit_with_recording].
    pub fn prepare_ring<'state>(
        &'state mut self,
        state: &'state mut UiPassState,
        draw_list: &DrawList,
        target: PassTargetKey,
        surface: UiSurface,
        upload: FrameRingUpload<'_>,
        config: PrepareConfig<'_>,
    ) -> Result<StagingUploadToken<'state>, RenderError> {
        let (inputs, _guard) = config.enter_prepare();
        let mut uploads = PrepareUploads::Ring {
            upload,
            atlas_staged: false,
        };
        let observer = inputs.startup_observer.map(StartupObserver::get);
        let prepared = self.prepare_frame(state, draw_list, target, surface, inputs, &mut uploads);
        let (_, paint_uploads) = prepared?;
        let _upload = super::prepare_span(observer, crate::PrepareStage::Upload);
        if let Some(frame) = &mut state.prepared {
            frame.awaiting_staging_submission = true;
        }
        self.stage_default_views(state, &mut |buffer, offset, bytes| {
            uploads.buffer(buffer, offset, bytes)
        })
        .inspect_err(|_| state.clear_glyph_pins())?;
        let atlas_staged = matches!(
            uploads,
            PrepareUploads::Ring {
                atlas_staged: true,
                ..
            }
        );
        Ok(StagingUploadToken {
            state,
            paint_uploads,
            ring: Some(RingPreparation {
                renderer: self,
                atlas_staged,
                recording: false,
            }),
            kind: Some(StagedUpload::Ring),
        })
    }

    /// Stages uniforms for an additional root view after ring preparation, for example a
    /// world-space projection. Match the attachment size and viewport supplied to [`crate::UiRenderPass`].
    /// The new extra view replaces the previous extra view. Recorded draws keep their
    /// uniform ranges until completion. Finish and confirm the upload before drawing.
    pub fn stage_view_with_ring<'state>(
        &self,
        state: &'state mut UiPassState,
        (attachment_size, viewport): ([u32; 2], [f32; 6]),
        projection: Option<Matrix>,
        upload: FrameRingUpload<'_>,
    ) -> Result<StagingUploadToken<'state>, RenderError> {
        self.check_recording_state(state)?;
        let (encoder, ring) = upload.into_parts();
        ring.check_device(&self.device)?;
        self.stage_root_view(
            state,
            attachment_size,
            viewport,
            projection,
            &mut |buffer, offset, bytes| {
                ring.copy_buffer(encoder, buffer, offset, bytes)?;
                Ok(())
            },
        )?;
        if let Some(frame) = &mut state.prepared {
            frame.awaiting_staging_submission = true;
        }
        Ok(StagingUploadToken {
            state,
            paint_uploads: PaintUploads::default(),
            ring: None,
            kind: Some(StagedUpload::ExtraView),
        })
    }

    fn prepare_frame(
        &mut self,
        state: &mut UiPassState,
        list: &DrawList,
        target: PassTargetKey,
        surface: UiSurface,
        inputs: PrepareInputs<'_>,
        uploads: &mut PrepareUploads<'_>,
    ) -> Result<(FrameStats, PaintUploads), RenderError> {
        let PrepareInputs {
            startup_observer,
            fonts,
            on_glyph_miss,
            glyphs,
            runs,
            style,
            scroll_offsets: offsets,
            attachment_extent: extent,
        } = inputs;
        let observer = startup_observer.map(StartupObserver::get);
        if let Some(size) = extent {
            if state.sandbox.is_some() && matches!(surface, UiSurface::WorldSpace3D { .. }) {
                return Err(RenderError::UnsupportedDrawCommand);
            }
            self.validate_attachment_size(size)?;
        }
        if let PrepareUploads::Ring { upload, .. } = uploads {
            upload.ring().check_device(&self.device)?;
        }
        if !Arc::ptr_eq(&state.renderer_id, &self.id) {
            return Err(RenderError::ForeignPassState);
        }
        let target = if let Some(presentation) = &state.sdr_surface {
            presentation.render_target(target)?
        } else {
            target
        };
        if let Some(trace) = &observer {
            trace.prepare_target(target);
        }
        use fret_render::GlyphRunSource;
        let summary = list.summary();
        let public = state.sandbox.is_none()
            && summary.map_or_else(
                || {
                    (!list.glyphs().is_empty() || !list.icons().is_empty())
                        && list.commands().iter().any(|cmd| {
                            matches!(
                                cmd,
                                DrawCmd::GlyphRun {
                                    source: GlyphRunSource::Text { .. }
                                        | GlyphRunSource::Icon { .. },
                                    ..
                                }
                            )
                        })
                },
                |summary| {
                    (summary.has_public_text_runs() && !list.glyphs().is_empty())
                        || (summary.has_icon_runs() && !list.icons().is_empty())
                },
            );
        let maintenance = !public
            && state.sandbox.is_none()
            && list.glyphs().is_empty()
            && self.atlas.needs_maintenance();
        let private_glyph_budget = if state.sandbox.is_some() {
            super::admission::SandboxPass::private_budget(self.private_glyph_budget)
        } else {
            self.private_glyph_budget
        };
        let (public_atlas, private_atlas) = if let Some(sandbox) = &mut state.sandbox {
            sandbox.public.collect_retired_pages();
            if let Some(private) = &mut sandbox.private {
                private.collect_retired_pages();
                private.update_budget(private_glyph_budget);
            }
            (sandbox.public.revisions(), sandbox.private.as_deref())
        } else {
            let shared = if public {
                self.atlas.revisions()
            } else {
                Default::default()
            };
            (shared, self.private_atlas.as_deref())
        };
        let private_atlas = private_atlas.map(GlyphAtlas::revisions).unwrap_or_default();
        let paint_payloads = list.paint_payloads();
        if let Some(entries) = &runs {
            let mut previous = None;
            for entry in entries.iter() {
                let Some(DrawCmd::GlyphRun { source, .. }) = list.commands().get(entry.command)
                else {
                    return Err(RenderError::InvalidDrawPayload);
                };
                if previous.is_some_and(|last| last >= entry.command) {
                    return Err(RenderError::InvalidDrawPayload);
                }
                previous = Some(entry.command);
                if entry.paint.material_id.is_some()
                    && (state.sandbox.is_some() || !matches!(source, GlyphRunSource::Text { .. }))
                {
                    return Err(RenderError::RestrictedGlyphMaterial);
                }
                if matches!(source, GlyphRunSource::Icon { .. }) {
                    return Err(RenderError::InvalidDrawPayload);
                }
            }
        }
        let signature = PrepareSignature {
            layer_target: self.isolated_layer_target_for_style(
                target,
                style,
                state.glyph_display_transfer,
            ),
            mode: glyphs.mode,
            text_mode: glyphs.text_mode,
            text_policy: self.text_policy,
            draw_list: list.cache_key(),
            paint_payloads: paint_payloads.map(fret_render::PaintPayloadBuffer::cache_key),
            logical_size: surface.logical_size(),
            scale: surface.scale_factor(),
            world_space: matches!(surface, UiSurface::WorldSpace3D { .. }),
            admission: self.admission_limits,
            sandbox: state.sandbox.as_ref().map(|sandbox| sandbox.quota),
            private_glyph_budget,
            target,
        };
        let Some(viewport_size) = validated_viewport(surface) else {
            state.prepared = None;
            state.glyph_ink = Default::default();
            state.last_stats = FrameStats::default();
            state.resources.clear();
            state.revisions.textures.clear();
            state.pipeline_pins = [None, None];
            state.clear_glyph_pins();
            return Err(RenderError::InvalidSurface);
        };
        if (signature.world_space
            || signature.sandbox.is_some()
            || list.pixel_origin() != [0.0, 0.0])
            && !offsets.is_empty()
        {
            return Err(RenderError::UnsupportedDrawCommand);
        }
        let pixel_extent = extent
            .or_else(|| state.sdr_surface.as_ref().map(|surface| surface.extent))
            .unwrap_or_else(|| viewport_size.map(|size| size.ceil() as u32));
        let runs_changed = state
            .prepared
            .as_ref()
            .is_some_and(|frame| frame.runs != runs);
        let reuse = self
            .prepare_fallback(
                state,
                signature,
                pixel_extent,
                uploads,
                public_atlas,
                private_atlas,
            )
            .or(runs_changed.then_some(PrepareFallbackReason::AtlasChanged))
            .or_else(|| {
                (!scroll_groups_match(&state.frame_buffers.scroll_groups, offsets))
                    .then_some(PrepareFallbackReason::ScrollOffsets)
            });
        if reuse.is_none()
            && let Some(frame) = &mut state.prepared
        {
            let uploaded = if offsets.is_empty() {
                Ok(0)
            } else {
                upload_scroll_offsets(
                    &mut state.frame_buffers,
                    state.geometry.instances.extra_start(),
                    offsets,
                    signature.scale,
                    &mut |buffer, offset, bytes| uploads.buffer(buffer, offset, bytes),
                )
            };
            let uploaded = match uploaded {
                Ok(bytes) => bytes,
                Err(error) => {
                    state.prepared = None;
                    state.clear_glyph_pins();
                    return Err(error);
                }
            };
            if frame.style != style {
                frame.style = style;
                if let Some(layers) = &mut state.layers {
                    layers.ready = false;
                    layers.confirmed = None;
                }
                if let Some(backdrop) = &mut state.backdrop {
                    backdrop.invalidate();
                }
            }
            frame.surface = surface;
            frame.reuse = if offsets.is_empty() {
                PrepareReuseOutcome::Hit
            } else {
                PrepareReuseOutcome::Miss(PrepareFallbackReason::ScrollOffsets)
            };
            if self.refresh_resource_bindings(&mut state.revisions) {
                if let Some(layers) = &mut state.layers {
                    layers.ready = false;
                    layers.confirmed = None;
                }
                if let Some(backdrop) = &mut state.backdrop {
                    backdrop.invalidate();
                }
            }
            state.last_stats.instance_upload_bytes = uploaded;
            state.last_stats.atlas_rasterizations = 0;
            state.last_stats.atlas_upload_bytes = 0;
            state.last_stats.atlas_uploads = 0;
            state.last_stats.glyph_evictions = 0;
            state.last_stats.reclaimed_tiles = 0;
            let eviction_limit = signature.admission.glyph_evictions(signature.sandbox);
            let mut shared = (public || maintenance).then(|| {
                self.atlas.prepare(
                    glyphs.priority,
                    self.max_new_glyphs,
                    eviction_limit,
                    glyphs.provisional,
                )
            });
            let (atlas, private) = if let Some(s) = state.sandbox.as_deref_mut() {
                s.public.begin_frame();
                s.public.max_evictions = eviction_limit;
                (Some(&mut s.public), &mut s.private)
            } else {
                (shared.as_deref_mut(), &mut self.private_atlas)
            };
            if let Some(atlas) = atlas {
                atlas.touch_pinned_pages(&state.glyph_pins.pages);
                if atlas.needs_trim() {
                    atlas.trim_after_prepare();
                }
                atlas.report(&mut state.last_stats, true);
            }
            drop(shared);
            if let Some(private) = private {
                private.begin_frame();
                private.max_evictions = private_eviction_limit(signature);
                private.touch_pinned_pages(&state.glyph_pins.pages);
                if signature.sandbox.is_some()
                    || (private.needs_trim() && private.max_evictions == 0)
                {
                    private.trim_to_budget();
                } else if private.needs_trim() {
                    private.trim_after_prepare();
                }
                (
                    state.last_stats.private_atlas_pages,
                    state.last_stats.private_atlas_bytes,
                ) = private.usage();
            }
            if !offsets.is_empty() {
                let shaded = scroll_shaded_pixels(
                    state.frame_buffers.scroll_static_shaded_pixels,
                    &state.frame_buffers.scroll_groups,
                    &state.frame_buffers.scroll_coverage_quads,
                    offsets,
                    signature.scale,
                    pixel_extent,
                );
                state.last_stats.set_draw_coverage(pixel_extent, shaded);
            }
            state.last_stats.reset_prepasses();
            let blit_pixels = state.presentation_blit_pixels(pixel_extent);
            state.last_stats.add_pass_pixels(blit_pixels);
            state.frame_buffers.observe_reuse();
            state.observe_retained_capacity(&self.device);
            return Ok((state.last_stats, PaintUploads::default()));
        }
        if state.prepared.as_ref().is_none_or(|p| {
            runs_changed
                || p.signature.mode != signature.mode
                || p.signature.text_mode != signature.text_mode
                || p.signature.text_policy != signature.text_policy
        }) {
            state.glyph_ink = Default::default();
        }
        state.glyph_ink.public.policy = signature.text_policy;
        state.glyph_ink.private.policy = signature.text_policy;
        state.glyph_ink.begin_frame(
            AtlasRasterSource {
                draw_list: signature.draw_list,
                logical_size: signature.logical_size,
                scale: signature.scale,
                world_space: signature.world_space,
                pixel_extent,
            },
            public_atlas.content,
            private_atlas.content,
        );
        let mut pass = PreparedPass {
            root_pipelines: UsedPipelines::default(),
            layer_pipelines: UsedPipelines::default(),
            prefix_pipelines: UsedPipelines::default(),
            runs,
            style,
            queue: uploads.queue().cloned(),
            signature,
            surface,
            public_atlas,
            private_atlas,
            consulted_atlas: false,
            has_private_text: false,
            shared_upload_serial: None,
            awaiting_staging_submission: false,
            reuse: PrepareReuseOutcome::Miss(
                reuse.unwrap_or(PrepareFallbackReason::NoPreviousFrame),
            ),
            unresolved_font: false,
            retry_pressure: crate::GlyphAtlasPressure::None,
            budget_exhausted: false,
            viewport_size,
            pixel_extent,
            max_texture_dimension: self
                .device
                .limits()
                .max_texture_dimension_2d
                .min(signature.admission.max_attachment_dimension),
            presentation_blit: state.sdr_surface.as_ref().is_some_and(|p| p.needs_blit()),
        };
        if pass.presentation_blit {
            self.validate_attachment_size(pixel_extent)?;
            super::admission::attachment_budget(&pass)?;
        }
        // The pass belongs to this renderer (checked above). Only a published, confirmed
        // frame on the same upload path can describe the contents of its GPU buffers.
        // grow() below invalidates each replaced allocation independently.
        let upload_buffer_reusable = state.prepared.as_ref().is_some_and(|frame| {
            !frame.awaiting_staging_submission && frame.queue.as_ref() == uploads.queue()
        });
        let geometry_reusable = upload_buffer_reusable
            && state.prepared.as_ref().is_some_and(|frame| {
                !frame.unresolved_font
                    && frame.signature.draw_list.id() == signature.draw_list.id()
                    && frame.signature.draw_list.font_scope() == signature.draw_list.font_scope()
                    && frame.signature.logical_size == signature.logical_size
                    && frame.signature.scale == signature.scale
                    && frame.pixel_extent == pixel_extent
                    && frame.signature.world_space == signature.world_space
                    && frame.signature.admission == signature.admission
                    && frame.signature.target == signature.target
                    && (!frame.consulted_atlas
                        || frame.public_atlas.content == public_atlas.content)
                    && (!frame.has_private_text
                        || frame.private_atlas.content == private_atlas.content)
                    && self.resources_current(&state.revisions)
            });
        let unresolved_font = Cell::new(false);
        let track = |source: Option<_>| {
            if source.is_none() {
                unresolved_font.set(true);
            }
            source
        };
        let resolve_local = |id| track(fonts.and_then(|resolver| resolver.resolve_font(id)));
        if let Some(sandbox) = &mut state.sandbox {
            self.validate_attachment_size(pass.pixel_extent)?;
            self.validate_target(target)?;
            sandbox.public.begin_frame();
            sandbox.public.max_evictions = signature.admission.glyph_evictions(signature.sandbox);
            if let Some(private) = &mut sandbox.private {
                private.begin_frame();
            }
        }
        let (admitted, mut admitted_pins) = if offsets.is_empty() {
            match self.preflight_compositing(
                state,
                list,
                &mut pass,
                (&resolve_local, on_glyph_miss, observer),
            )? {
                Some((stats, pins)) => (Some(stats), Some(pins)),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        state.prepared = None;
        state.last_stats = FrameStats::default();
        state.resources.clear();
        state.pipeline_pins = [None, None];
        if admitted.is_none() {
            state.revisions.textures.clear();
            state.revisions.materials.clear();
        }
        if !self.pipelines.contains_key(&target)
            && let Err(error) = self.validate_target(target)
        {
            state.clear_glyph_pins();
            return Err(error);
        }
        if signature.sandbox.is_none()
            && let Some(private) = &mut self.private_atlas
        {
            private.begin_frame();
            private.max_evictions = private_eviction_limit(signature);
        }
        // Recorded passes keep the old pin set until their GPU work completes.
        state.clear_glyph_pins();
        let pins = &mut Arc::get_mut(&mut state.glyph_pins)
            .expect("unique frame glyph pins")
            .pages;
        if let Some(mut preflight_pins) = admitted_pins.take() {
            if let Some(sandbox) = &mut state.sandbox {
                std::mem::swap(pins, &mut preflight_pins);
                sandbox.public.touch_pinned_pages(pins);
                if let Some(private) = &mut sandbox.private {
                    private.touch_pinned_pages(pins);
                }
            } else {
                preflight_pins.clear();
            }
            if preflight_pins.capacity() <= super::MAX_GLYPH_PIN_SCRATCH_CAP {
                self.glyph_pin_scratch = preflight_pins;
            }
        }
        let geometry = &mut state.geometry;
        state.frame_buffers.scroll_groups.clear();
        state.frame_buffers.scroll_coverage_quads.clear();
        state.frame_buffers.scroll_static_shaded_pixels = 0;

        geometry.texture_flags.clear();
        if public {
            let mut register = |id| {
                if let Ok(flags) = self.texture_flags(id, &mut state.revisions) {
                    geometry.texture_flags.insert(id, flags);
                }
            };
            if let Some(ids) = summary.and_then(|s| s.texture_ids()) {
                for &id in ids {
                    register(id);
                }
            } else {
                for cmd in list.commands() {
                    if let DrawCmd::Sprite { texture, .. }
                    | DrawCmd::ExternalTexture { texture, .. } = *cmd
                    {
                        register(texture);
                    }
                }
            }
        }
        let geometry_span = super::prepare_span(observer, crate::PrepareStage::Geometry);
        let fonts_span = super::prepare_span(observer, crate::PrepareStage::Glyph);
        let mut faces = self.faces.take();
        if public
            && let Some(fonts) = fonts
            && summary.is_none_or(|s| s.has_public_text_runs() || s.has_private_text_runs())
        {
            for cmd in list.commands() {
                let DrawCmd::GlyphRun {
                    source,
                    color,
                    stroke_width,
                    flags,
                    ..
                } = *cmd
                else {
                    continue;
                };
                if super::instances::unit_opacity(color.a) == 0.0 {
                    continue;
                }
                let (start, count, shared) = match source {
                    GlyphRunSource::Text { start, count } => (start, count, true),
                    GlyphRunSource::PrivateText { start, count } => (start, count, false),
                    GlyphRunSource::Icon { .. } => continue,
                };
                let Some(run) = list
                    .glyphs()
                    .get(start as usize..start.saturating_add(count) as usize)
                else {
                    continue;
                };
                if let Some(samples) = list.glyph_modulations(source) {
                    let fill = stroke_width == 0.0 && !flags.tint_color_glyphs();
                    for (glyph, sample) in run.iter().zip(samples) {
                        if super::instances::unit_opacity(sample.apply(color, fill).a) != 0.0 {
                            faces.add(fonts, std::slice::from_ref(glyph), shared);
                        }
                    }
                } else {
                    faces.add(fonts, run, shared);
                }
            }
        }
        let resolve = |id| {
            if public {
                track(faces.source(id))
            } else {
                resolve_local(id)
            }
        };
        let cache = public.then(|| self.atlas.clone());
        let mut shared = cache.as_ref().map(|cache| {
            cache.prepare(
                glyphs.priority,
                self.max_new_glyphs,
                signature.admission.glyph_evictions(None),
                glyphs.provisional,
            )
        });
        if let Some(a) = shared.as_deref_mut() {
            pass.public_atlas = a.revisions();
            faces.remember(a, list.font_scope());
        }
        drop(fonts_span);
        let collected = match admitted {
            Some(stats) => Ok(stats),
            None if !offsets.is_empty() => {
                geometry.collect_scroll_quads(list, &pass, &mut state.frame_buffers, offsets)
            }
            None => self.walk_geometry(
                geometry,
                list,
                &mut pass,
                &mut state.revisions,
                (&resolve, on_glyph_miss, observer),
                Some((pins, None, &mut state.glyph_ink, shared.as_deref_mut())),
            ),
        };
        self.faces = faces.recycle();
        let mut stats = collected.inspect_err(|_| {
            geometry.batcher.invalidate();
            pins.clear();
        })?;
        if admitted.is_none()
            && let Some(layers) = &mut state.layers
        {
            layers.retain_backings(
                geometry,
                &pass,
                pass.signature.layer_target,
                state.backdrop.as_deref(),
            );
        }
        let destination_reads = geometry.reads_destination();
        if !self.capabilities.backdrop && (!geometry.backdrops.is_empty() || destination_reads) {
            geometry.batcher.invalidate();
            pins.clear();
            return Err(RenderError::UnsupportedBackdropTarget);
        }
        let layer_target = if geometry.layers.active_count > 0 {
            let Some(target) = pass.signature.layer_target else {
                geometry.batcher.invalidate();
                pins.clear();
                return Err(RenderError::UnsupportedLayerTarget);
            };
            Some(target)
        } else {
            None
        };
        geometry.batcher.finish();
        stats.draw_calls = geometry.batcher.batches.len() as u32;
        stats.batch_breaks = geometry.batcher.breaks;
        let limits = self.device.limits();
        let limit = limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size)
            .min(usize::MAX as u64);
        let buffers = &mut state.frame_buffers;
        let size = geometry.instances.pack_for_upload(
            &geometry.batcher,
            geometry_reusable.then_some(&buffers.uploads),
            limit,
        );
        let clips = bytemuck::cast_slice(&geometry.gpu_clips);
        let clip_bytes = std::mem::size_of_val(geometry.gpu_clips.as_slice()) as u64;
        if size > limit || clip_bytes > limit {
            pins.clear();
            return Err(RenderError::InstanceBufferFull);
        }
        drop(geometry_span);
        let upload_span = super::prepare_span(observer, crate::PrepareStage::Upload);
        let (atlas, private) = if let Some(s) = state.sandbox.as_deref_mut() {
            (Some(&mut s.public), &mut s.private)
        } else {
            (shared.as_deref_mut(), &mut self.private_atlas)
        };
        if let Some(atlas) = atlas {
            atlas.trim_after_prepare();
            (stats.atlas_upload_bytes, stats.atlas_uploads) = uploads
                .atlas(&self.device, atlas)
                .inspect_err(|_| pins.clear())?;
            if public && stats.atlas_uploads != 0 {
                pass.shared_upload_serial = Some(atlas.upload_serial());
            }
            atlas.report(&mut stats, false);
            pass.retry_pressure = atlas.retry_pressure;
            pass.budget_exhausted = atlas.budget_exhausted;
            atlas
                .snapshot_bindings(pins)
                .inspect_err(|_| pins.clear())?;
        }
        drop(shared);
        if maintenance {
            let mut a = self.atlas.prepare(
                glyphs.priority,
                self.max_new_glyphs,
                signature.admission.glyph_evictions(None),
                false,
            );
            a.trim_after_prepare();
            a.report(&mut stats, false);
        }
        if let Some(private) = private {
            private.max_evictions = private_eviction_limit(signature);
            // A private atlas may have been created during collection.
            pass.private_atlas = private.revisions();
            if private.max_evictions == 0 && private.needs_trim() {
                // The previous pins protected rollback until admission succeeded.
                private.trim_to_budget();
            } else {
                private.trim_after_prepare();
            }
            uploads
                .atlas(&self.device, private)
                .inspect_err(|_| pins.clear())?;
            (stats.private_atlas_pages, stats.private_atlas_bytes) = private.usage();
            pass.retry_pressure = pass.retry_pressure.max(private.retry_pressure);
            pass.budget_exhausted |= private.budget_exhausted;
        }
        let [instances_resized, clips_resized] =
            buffers.grow(&self.device, size, clip_bytes, limit);
        state
            .uniforms
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .update_geometry(&geometry.transforms, instances_resized || clips_resized);
        // An indexed paint revision can change while its instance words stay identical.
        let incremental = upload_buffer_reusable
            && (signature.paint_payloads.is_some() || incremental_upload(size.max(clip_bytes)));
        geometry.instances.stage(
            &geometry.batcher,
            &mut buffers.uploads,
            incremental && !instances_resized,
        );
        buffers
            .uploads
            .clips
            .stage(clips, incremental && !clips_resized);
        stats.instance_upload_bytes = upload_ranges(buffers, &mut |buffer, offset, bytes| {
            uploads.buffer(buffer, offset, bytes)
        })
        .inspect_err(|_| pins.clear())?;
        drop(upload_span);
        pass.unresolved_font = unresolved_font.get();
        let mut filter_stages = super::backdrop::FilterStages::default();
        let mut backdrop_ct = 0;
        let mut backdrop_usage = super::backdrop::BackdropUsage::default();
        let mut indexed_paint = [false; 2];
        let mut used_root = UsedPipelines::default();
        let mut used_layer = UsedPipelines::default();
        // An SDR presentation pass can composite into a linear float intermediate.
        // Isolated layers are also linear and never inherit the root calibration.
        let simple_root = !signature.world_space
            && state.hdr_headroom.is_none()
            && (state.sdr_surface.is_some()
                || matches!(
                    target.color_format().remove_srgb_suffix(),
                    wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Bgra8Unorm
                ));
        let mut bind_texture =
            |textures: &super::TextureRegistry, id| -> Result<bool, RenderError> {
                let id = TextureId(id);
                let texture = state
                    .revisions
                    .textures
                    .get_mut(&id)
                    .ok_or(RenderError::MissingTexture(id))?;
                let slot = match &mut texture.binding {
                    Some(slot) => slot,
                    None => texture.binding.insert(
                        textures
                            .get(&id)
                            .filter(|slot| slot.geometry_revision == texture.geometry_revision)
                            .ok_or(RenderError::InvalidatedTextureCandidate)?,
                    ),
                };
                slot.simple_sampling()
            };
        for (index, batch) in geometry.batcher.batches.iter().enumerate() {
            let (batch_target, used) = if let Some(scope) = batch.key.scope.checked_sub(1) {
                if geometry.layers.draws[scope as usize].pixels.is_none() {
                    stats.draw_calls -= 1;
                    state.resources.push(BatchResources::Inactive);
                    continue;
                }
                (layer_target.expect("active layer target"), &mut used_layer)
            } else {
                (target, &mut used_root)
            };
            // Classify whole batches after sorting. Never split or reorder overlapping images.
            let simple = || {
                (batch.key.scope != 0 || simple_root)
                    && geometry.instances.simple_images(
                        batch,
                        &geometry.batcher,
                        &geometry.gpu_clips,
                    )
            };
            let resources = match batch.key.op {
                Draw(DrawPipeline::SimpleQuad) => {
                    if !used.has(UsedPipelines::SIMPLE_QUAD_CLIPPED) {
                        used.mark(geometry.instances.simple_quad_kind(
                            batch,
                            &geometry.batcher,
                            &geometry.gpu_clips,
                        ));
                    }
                    BatchResources::None
                }
                Draw(DrawPipeline::Quad) => {
                    if !used.has(UsedPipelines::QUAD | UsedPipelines::INDEXED_GRADIENT) {
                        used.mark(geometry.instances.quad_kind(
                            batch,
                            &geometry.batcher,
                            &geometry.gpu_clips,
                        ));
                    }
                    BatchResources::None
                }
                Draw(DrawPipeline::GradientQuad) => {
                    indexed_paint[IndexedPaint::Gradient as usize] = true;
                    used.mark(UsedPipelines::INDEXED_GRADIENT);
                    BatchResources::None
                }
                Draw(DrawPipeline::Glyph(page))
                | Draw(DrawPipeline::PrivateGlyph(page))
                | Draw(DrawPipeline::MaterialGlyph(page, _)) => {
                    let material = if let Draw(DrawPipeline::MaterialGlyph(_, id)) = batch.key.op {
                        if state.sandbox.is_some() {
                            return Err(RenderError::RestrictedGlyphMaterial);
                        }
                        let id = MaterialId(id);
                        let material = self.glyph_material(id, batch_target)?;
                        state.revisions.materials.insert(
                            (id, batch_target),
                            super::PreparedMaterial::from_material(&material),
                        );
                        Some(material)
                    } else {
                        None
                    };
                    let (binding, distance) =
                        if matches!(batch.key.op, Draw(DrawPipeline::PrivateGlyph(_))) {
                            state
                                .sandbox
                                .as_ref()
                                .map_or(self.private_atlas.as_deref(), |s| s.private.as_deref())
                                .and_then(|atlas| atlas.binding(page))
                        } else {
                            pins.iter().find_map(|pin| pin.public_binding(page))
                        }
                        .ok_or(RenderError::GlyphAtlasFull)?;
                    if material.is_none() {
                        geometry.mark_glyph_pipeline(used, batch, distance, signature.world_space);
                    }
                    BatchResources::Glyph {
                        material,
                        binding: binding.clone(),
                        distance,
                    }
                }
                Draw(DrawPipeline::Sprite(id) | DrawPipeline::External(id)) => {
                    let full = if matches!(batch.key.op, Draw(DrawPipeline::Sprite(_))) {
                        UsedPipelines::SPRITE
                    } else {
                        UsedPipelines::EXTERNAL
                    };
                    if bind_texture(&self.textures, id)? && simple() {
                        used.mark(UsedPipelines::SIMPLE_EXTERNAL);
                        // On browser WebGPU, eagerly build the fallback pipeline during prepare
                        // so a later sampler swap or calibration change never compiles lazily.
                        #[cfg(target_arch = "wasm32")]
                        used.mark(full);
                        BatchResources::SimpleImage
                    } else {
                        used.mark(full);
                        BatchResources::None
                    }
                }
                Draw(DrawPipeline::BgImage(id)) => {
                    bind_texture(&self.textures, id)?;
                    indexed_paint[IndexedPaint::BgImage as usize] = true;
                    used.mark(UsedPipelines::BG_IMAGE);
                    BatchResources::None
                }
                PreparedOp::Backdrop(id) => {
                    filter_stages.capture(geometry.backdrops[id as usize]);
                    backdrop_ct += 1;
                    backdrop_usage.builtin_composite = true;
                    if let Some(scope) = batch.key.scope.checked_sub(1) {
                        backdrop_usage.captures_in_layer = true;
                        backdrop_usage.coverage |=
                            geometry.layers.draws[scope as usize].uses_parent_scene();
                    }
                    stats.draw_calls += super::BackdropPipelines::COMPOSITE_DRAW_CALLS - 1;
                    BatchResources::None
                }
                PreparedOp::Layer(id) => {
                    let mut resources = BatchResources::None;
                    let layer = geometry
                        .layers
                        .bind_batches(id, index, &geometry.batcher.batches);
                    let pixels = layer.pixels;
                    let composites_scene = layer.composites_scene();
                    if pixels.is_some() {
                        filter_stages.layer(
                            layer.effect,
                            signature.scale,
                            layer.uses_parent_scene(),
                        );
                    }
                    let mode = layer.blend_mode;
                    let parent = layer.parent;
                    let filtered = layer.is_filtered();
                    if pixels.is_none() {
                        stats.draw_calls -= 1;
                    } else {
                        let parent_uses_scene = parent.checked_sub(1).is_some_and(|parent| {
                            geometry.layers.draws[parent as usize].uses_parent_scene()
                        });
                        if composites_scene {
                            backdrop_usage.scene_layers[usize::from(filtered)] = true;
                            backdrop_usage.filtered_scene_coverage |= filtered && parent_uses_scene;
                            if parent_uses_scene && !filtered {
                                used.mark(UsedPipelines::EXTERNAL);
                            }
                            stats.draw_calls += 1;
                        } else if mode != BlendMode::SrcOver || filtered {
                            self.ensure_layer_blend(batch_target, mode, filtered, observer);
                            let scene_mask = parent_uses_scene && mode.is_destination_mask();
                            if scene_mask {
                                backdrop_usage.scene_masks
                                    [super::BackdropPipelines::scene_mask_index(mode, filtered)] =
                                    true;
                            } else if parent_uses_scene && mode == BlendMode::SrcIn {
                                backdrop_usage.scene_masks
                                    [super::BackdropPipelines::scene_mask_index(mode, filtered)] =
                                    true;
                                self.ensure_layer_blend(
                                    batch_target,
                                    BlendMode::DstIn,
                                    filtered,
                                    observer,
                                );
                            } else if parent_uses_scene && filtered && mode != BlendMode::SrcOver {
                                self.ensure_layer_blend(
                                    batch_target,
                                    BlendMode::SrcOver,
                                    true,
                                    observer,
                                );
                            } else if parent_uses_scene && !filtered {
                                used.mark(UsedPipelines::EXTERNAL);
                            }
                            stats.draw_calls += u32::from(
                                matches!(mode, BlendMode::Screen | BlendMode::Multiply)
                                    || scene_mask,
                            );
                        } else if simple() {
                            used.mark(UsedPipelines::SIMPLE_EXTERNAL);
                            #[cfg(target_arch = "wasm32")]
                            used.mark(UsedPipelines::EXTERNAL);
                            resources = BatchResources::SimpleImage;
                        } else {
                            used.mark(UsedPipelines::EXTERNAL);
                        }
                    }
                    resources
                }
                Draw(DrawPipeline::Custom(id)) => {
                    let id = MaterialId(id);
                    let material = Arc::clone(&self.materials[&(id, batch_target)]);
                    if let Some(scope) = batch.key.scope.checked_sub(1) {
                        backdrop_usage.material_coverage |=
                            geometry.layers.draws[scope as usize].uses_parent_scene();
                    }
                    BatchResources::Custom(material)
                }
                Draw(DrawPipeline::BackdropCustom(id, backdrop_id)) => {
                    let id = MaterialId(id);
                    let material = Arc::clone(&self.materials[&(id, batch_target)]);
                    filter_stages.capture(geometry.backdrops[backdrop_id as usize]);
                    backdrop_ct += 1;
                    if let Some(scope) = batch.key.scope.checked_sub(1) {
                        backdrop_usage.captures_in_layer = true;
                        backdrop_usage.material_coverage |=
                            geometry.layers.draws[scope as usize].uses_parent_scene();
                    }
                    BatchResources::Custom(material)
                }
                PreparedOp::RenderSlot(_) => {
                    stats.draw_calls -= 1;
                    BatchResources::None
                }
            };
            state.resources.push(resources);
        }
        self.ensure_filter_stages(signature.layer_target, filter_stages, observer);
        let needs_backdrop_pipelines = backdrop_usage.needs_pipelines();
        let needs_backdrop = backdrop_ct > 0 || needs_backdrop_pipelines;
        let prefix_pipelines = if !needs_backdrop && !destination_reads {
            state.backdrop = None;
            None
        } else {
            if needs_backdrop_pipelines {
                self.ensure_backdrop_pipelines(
                    (target, signature.layer_target),
                    observer,
                    backdrop_usage,
                );
            } else {
                self.ensure_filter_layouts(signature.layer_target);
            }
            let backdrop = state.backdrop.get_or_insert_with(Box::default);
            backdrop.resize(geometry.backdrops.len(), backdrop_ct);
            backdrop
                .prepare_prefix(
                    self,
                    geometry,
                    &state.resources,
                    &mut state.revisions,
                    &signature,
                    observer,
                )
                .inspect_err(|_| {
                    pins.clear();
                    state.resources.clear();
                    state.revisions.textures.clear();
                    state.backdrop = None;
                })?
        };
        if layer_target.is_some() || state.layers.is_some() {
            let layers = state.layers.get_or_insert_with(Box::default);
            let cacheable = !signature.world_space
                && target.depth_format().is_none()
                && backdrop_ct == 0
                && matches!(geometry.layers.draws.as_slice(), [layer]
                    if layer.parent == 0 && layer.pixels.is_some()
                        && layer.blend_mode == fret_render::BlendMode::SrcOver && layer.effect.is_identity())
                && geometry.batcher.batches.iter().all(|batch| {
                    matches!(
                        batch.key.op,
                        Draw(
                            DrawPipeline::SimpleQuad
                                | DrawPipeline::Quad
                                | DrawPipeline::GradientQuad
                        ) | PreparedOp::Layer(0)
                    )
                });
            layers.assign(
                geometry,
                &pass,
                layer_target,
                cacheable,
                state.backdrop.as_deref(),
            );
        }
        let paint_span = super::prepare_span(observer, crate::PrepareStage::Upload);
        let paint_uploads = self
            .stage_paint(
                &mut state.paint_buffers,
                indexed_paint,
                paint_payloads,
                &limits,
                &mut |buffer, offset, bytes| uploads.buffer(buffer, offset, bytes),
            )
            .inspect_err(|_| {
                pins.clear();
                state.resources.clear();
                state.revisions.textures.clear();
            })?;
        drop(paint_span);
        let mut ensure = |key, used| {
            super::PipelineSet::ensure_used(self, key, used, startup_observer).inspect_err(|_| {
                pins.clear();
                state.resources.clear();
                state.revisions.textures.clear();
                state.backdrop = None;
            })
        };
        // A prefix distinct from the root can still share the isolated layer target.
        let mut shared_layer_target = layer_target;
        if let Some((key, used)) = prefix_pipelines {
            if Some(key) == signature.layer_target {
                shared_layer_target = Some(key);
                used_layer = used_layer.merged(used);
            } else {
                pass.prefix_pipelines = used.selected();
                ensure(key, pass.prefix_pipelines)?;
            }
        }
        if let Some(key) = shared_layer_target {
            if key == target {
                used_root = used_root.merged(used_layer);
            } else {
                pass.layer_pipelines = used_layer.selected();
                ensure(key, pass.layer_pipelines)?;
            }
        }
        pass.root_pipelines = used_root.selected();
        ensure(target, pass.root_pipelines)?;
        stats.instance_upload_bytes += paint_uploads.bytes;
        if pass.has_private_text {
            // Preserve the zero/nonzero staging signal without exposing the glyph stride.
            stats.instance_upload_bytes = stats.instance_upload_bytes.next_multiple_of(4096);
        }
        stats.peak_vram_estimate_bytes = stats.atlas_residency_bytes();
        if let Some(presentation) = &mut state.sdr_surface {
            presentation.prepare(self, pixel_extent, observer);
            stats.add_pass_pixels(presentation.blit_pass_pixels(pixel_extent));
        }
        state.pipeline_pins = [Some(target), layer_target]
            .map(|key| key.map(|key| Arc::clone(self.pipeline_owners.entry(key).or_default())));
        Arc::get_mut(&mut state.glyph_pins)
            .expect("unique frame glyph pins")
            .mark_prepared();
        state.pins_released = false;
        state.prepared = Some(pass);
        state.last_stats = stats;
        state.observe_retained_capacity(&self.device);
        Ok((stats, paint_uploads))
    }

    fn preflight_compositing<'a>(
        &mut self,
        state: &mut UiPassState,
        list: &DrawList,
        pass: &mut PreparedPass,
        fonts: (
            &dyn Fn(u32) -> Option<fret_render::FontSource<'a>>,
            GlyphMissHandler,
            super::Observer<'_>,
        ),
    ) -> Result<Option<(FrameStats, Vec<crate::atlas::GlyphPagePin>)>, RenderError> {
        let observer = fonts.2;
        if pass.signature.sandbox.is_none()
            && !super::admission::needs_compositing_preflight(
                list,
                pass,
                state.layers.as_deref(),
                state.backdrop.is_some(),
            )
        {
            return Ok(None);
        }
        let mut geometry = std::mem::take(&mut self.admission_geometry);
        let mut revisions = std::mem::take(&mut self.admission_revisions);
        revisions.textures.clear();
        revisions.materials.clear();
        struct SuspendedPreparedPins<'a> {
            pins: &'a crate::atlas::GlyphPins,
            suspended: bool,
        }

        impl Drop for SuspendedPreparedPins<'_> {
            fn drop(&mut self) {
                if self.suspended {
                    self.pins.restore_prepared();
                }
            }
        }

        let mut pins = std::mem::take(&mut self.glyph_pin_scratch);
        pins.clear();
        let suspended_prepared = if let Some(sandbox) = state.sandbox.as_deref_mut() {
            let suspended = state.glyph_pins.suspend_prepared();
            if Arc::strong_count(&state.glyph_pins) == 1 {
                sandbox.public.set_superseded_pins(&state.glyph_pins.pages);
                if let Some(private) = &mut sandbox.private {
                    private.set_superseded_pins(&state.glyph_pins.pages);
                }
            }
            Some(SuspendedPreparedPins {
                pins: state.glyph_pins.as_ref(),
                suspended,
            })
        } else {
            None
        };
        // Ordinary text must pass attachment admission before even a cache lookup.
        // Probe conservative layer bounds without building a second instance stream.
        let probe = state.sandbox.is_none()
            && list.summary().map_or_else(
                || !list.glyphs().is_empty() || !list.icons().is_empty(),
                |s| {
                    ((s.has_public_text_runs() || s.has_private_text_runs())
                        && !list.glyphs().is_empty())
                        || (s.has_icon_runs() && !list.icons().is_empty())
                },
            );
        let glyphs = (!probe).then_some((
            &mut pins,
            state.sandbox.as_deref_mut(),
            &mut state.glyph_ink,
            None,
        ));
        let geometry_span = super::prepare_span(observer, crate::PrepareStage::Geometry);
        let collected =
            self.walk_geometry(&mut geometry, list, pass, &mut revisions, fonts, glyphs);
        drop(geometry_span);
        if let Some(sandbox) = state.sandbox.as_deref_mut() {
            sandbox.public.clear_superseded_pins();
            if let Some(private) = &mut sandbox.private {
                private.clear_superseded_pins();
            }
        }
        drop(suspended_prepared);
        let checked = collected.and_then(|stats| {
            if let Some(layers) = &mut state.layers {
                layers.retain_backings(
                    &mut geometry,
                    pass,
                    pass.signature.layer_target,
                    state.backdrop.as_deref(),
                );
            }
            super::admission::admit_attachments(&geometry, pass, state.backdrop.as_deref())?;
            if let Some(quota) = pass.signature.sandbox {
                super::admission::admit_sandbox(&geometry, pass, quota, state.backdrop.as_deref())?;
                if !self.capabilities.backdrop
                    && (!geometry.backdrops.is_empty() || geometry.reads_destination())
                {
                    return Err(RenderError::UnsupportedBackdropTarget);
                }
                if pass.signature.layer_target.is_none() && geometry.layers.active_count > 0 {
                    return Err(RenderError::UnsupportedLayerTarget);
                }
            }
            Ok(stats)
        });
        let result = match checked {
            Ok(stats) if !probe => {
                std::mem::swap(&mut geometry, &mut state.geometry);
                std::mem::swap(&mut revisions, &mut state.revisions);
                Ok(Some((stats, std::mem::take(&mut pins))))
            }
            Ok(_) => {
                geometry.batcher.invalidate();
                Ok(None)
            }
            Err(
                error @ (RenderError::GpuAdmissionExceeded { .. }
                | RenderError::GpuAdmissionOverflow),
            ) => {
                geometry.batcher.invalidate();
                Err(error)
            }
            Err(error) if pass.signature.sandbox.is_some() => {
                geometry.batcher.invalidate();
                Err(error)
            }
            Err(_) => {
                // Let the normal collection path preserve its error ordering and invalidation.
                geometry.batcher.invalidate();
                Ok(None)
            }
        };
        pins.clear();
        if result.is_err()
            && let Some(sandbox) = state.sandbox.as_deref_mut()
        {
            sandbox.public.trim_to_budget();
            if let Some(private) = &mut sandbox.private {
                private.trim_to_budget();
            }
        }
        if pins.capacity() <= super::MAX_GLYPH_PIN_SCRATCH_CAP {
            self.glyph_pin_scratch = pins;
        }
        revisions.textures.clear();
        self.admission_geometry = geometry;
        self.admission_revisions = revisions;
        result
    }

    fn prepare_fallback(
        &self,
        state: &UiPassState,
        signature: PrepareSignature,
        pixel_extent: [u32; 2],
        uploads: &PrepareUploads<'_>,
        public_atlas: crate::atlas::AtlasRevisions,
        private_atlas: crate::atlas::AtlasRevisions,
    ) -> Option<PrepareFallbackReason> {
        use PrepareFallbackReason as Reason;

        let Some(frame) = &state.prepared else {
            return Some(Reason::NoPreviousFrame);
        };
        let old = frame.signature;
        Some(
            if state.pins_released
                || old.mode != signature.mode
                || old.text_mode != signature.text_mode
                || old.text_policy != signature.text_policy
            {
                Reason::AtlasChanged
            } else if frame.awaiting_staging_submission {
                Reason::StagingNotSubmitted
            } else if frame.unresolved_font {
                Reason::UnresolvedFont
            } else if state.has_deferred_glyphs() {
                Reason::DeferredGlyphs
            } else if frame.queue.as_ref() != uploads.queue() {
                Reason::UploadPathChanged
            } else if old.draw_list != signature.draw_list
                || old.paint_payloads != signature.paint_payloads
            {
                Reason::DrawListChanged
            } else if old.logical_size != signature.logical_size
                || old.scale != signature.scale
                || old.world_space != signature.world_space
                || frame.pixel_extent != pixel_extent
            {
                Reason::SurfaceChanged
            } else if old.target != signature.target || old.layer_target != signature.layer_target {
                Reason::TargetChanged
            } else if old.admission != signature.admission || old.sandbox != signature.sandbox {
                Reason::AdmissionChanged
            } else if (frame.consulted_atlas && frame.public_atlas.content != public_atlas.content)
                || (frame.has_private_text && frame.private_atlas.content != private_atlas.content)
                || (frame.budget_exhausted
                    && (frame.public_atlas.capacity != public_atlas.capacity
                        || frame.private_atlas.capacity != private_atlas.capacity))
            {
                Reason::AtlasChanged
            } else if !self.resources_current(&state.revisions) {
                Reason::ResourcesChanged
            } else {
                return None;
            },
        )
    }

    fn resources_current(&self, revisions: &ResourceRevisions) -> bool {
        let textures_current = revisions.textures.is_empty()
            || self.textures.read(|entries| {
                revisions.textures.iter().all(|(id, prepared)| {
                    entries
                        .slots
                        .get(id)
                        .is_some_and(|slot| slot.geometry_revision == prepared.geometry_revision)
                })
            });
        textures_current
            && revisions.materials.iter().all(|(&(id, target), prepared)| {
                self.materials
                    .get(&(id, target))
                    .is_some_and(|material| material.revision == prepared.revision)
            })
    }

    fn refresh_resource_bindings(&self, revisions: &mut ResourceRevisions) -> bool {
        let mut changed = false;
        for (id, prepared) in &mut revisions.textures {
            if let Some(binding) = &mut prepared.binding
                && let Some(current) = self
                    .textures
                    .get(id)
                    .filter(|slot| slot.geometry_revision == prepared.geometry_revision)
            {
                let content_revision = current.content_revision();
                if prepared.content_revision != content_revision {
                    prepared.content_revision = content_revision;
                    changed = true;
                }
                if !Arc::ptr_eq(&current, binding) {
                    *binding = current;
                    changed = true;
                }
            }
        }
        for (&(id, target), prepared) in &mut revisions.materials {
            if let Some(material) = self.materials.get(&(id, target)) {
                let content_revision = material.content_revision();
                if prepared.content_revision != content_revision {
                    prepared.content_revision = content_revision;
                    changed = true;
                }
            }
        }
        changed
    }
}

pub(super) fn private_eviction_limit(signature: PrepareSignature) -> u32 {
    if signature.sandbox.is_some() {
        0
    } else {
        signature.admission.glyph_evictions(None)
    }
}

fn upload_ranges(
    buffers: &FrameBuffers,
    upload: &mut impl FnMut(&wgpu::Buffer, u64, &[u8]) -> Result<(), RenderError>,
) -> Result<u64, RenderError> {
    let mut size = 0;
    for (buffer, data) in [
        (&buffers.instances, &buffers.uploads.instances),
        (&buffers.clips, &buffers.uploads.clips),
    ] {
        for (offset, bytes) in data.writes() {
            upload(buffer, offset, bytes)?;
            size += bytes.len() as u64;
        }
    }
    Ok(size)
}

fn scroll_groups_match(groups: &[ScrollGroup], offsets: ScrollOffsets<'_>) -> bool {
    groups.len() == offsets.len()
        && groups
            .iter()
            .zip(offsets)
            .all(|(group, (command, _))| group.command == *command)
}

fn upload_scroll_offsets(
    buffers: &mut FrameBuffers,
    start: u32,
    offsets: ScrollOffsets<'_>,
    scale: f32,
    upload: &mut impl FnMut(&wgpu::Buffer, u64, &[u8]) -> Result<(), RenderError>,
) -> Result<u64, RenderError> {
    let data = &mut buffers.uploads;
    data.instances
        .update_scroll_offsets(start, &buffers.scroll_groups, offsets, scale)?;
    data.clips.dirty.clear();
    upload_ranges(buffers, upload)
}

fn scroll_shaded_pixels(
    static_pixels: u64,
    groups: &[ScrollGroup],
    quads: &[ScrollCoverageQuad],
    offsets: ScrollOffsets<'_>,
    scale: f32,
    pixel_extent: [u32; 2],
) -> u64 {
    let mut shaded = static_pixels;
    for quad in quads {
        let group_index = quad.group as usize;
        let group = &groups[group_index];
        let offset = offsets[group_index].1;
        let world = [group.parent[0] + offset[0], group.parent[1] + offset[1]];
        let actual = Bounds {
            min: [quad.local.min[0] + world[0], quad.local.min[1] + world[1]],
            max: [quad.local.max[0] + world[0], quad.local.max[1] + world[1]],
        }
        .intersection(quad.clip);
        if let Some(pixels) = PixelRegion::crop(actual, scale, pixel_extent) {
            shaded = shaded.saturating_add(pixel_area(pixels.size));
        }
    }
    shaded
}

impl Geometry {
    // Regular collection culls and elides clips at one pose. A moving quad needs its
    // entire swept clip intersection for ordering and a stationary GPU clip handle.
    fn collect_scroll_quads(
        &mut self,
        list: &DrawList,
        pass: &PreparedPass,
        buffers: &mut FrameBuffers,
        offsets: ScrollOffsets<'_>,
    ) -> Result<FrameStats, RenderError> {
        let groups = &mut buffers.scroll_groups;
        let coverage_quads = &mut buffers.scroll_coverage_quads;
        let static_shaded_pixels = &mut buffers.scroll_static_shaded_pixels;
        if list.pixel_origin() != [0.0, 0.0] {
            return Err(RenderError::UnsupportedDrawCommand);
        }
        self.batcher.begin();
        self.instances.clear();
        self.instances.reserve_scroll_offsets(offsets.len());
        self.gpu_clips.clear();
        self.clips.clear();
        self.clip_records.clear();
        self.polygon_planes.clear();
        self.transforms.clear();
        self.transforms.push(IDENTITY);
        self.transform_ids.clear();
        self.transform_stack.clear();
        self.layers.clear();
        self.backdrops.clear();
        self.render_slots.clear();
        self.shaded_pixels = 0;
        self.shading_extent = pass.pixel_extent;
        let (width, height) = pass.signature.logical_size;
        let scale = pass.signature.scale;
        let mut clip = ClipState::new(Bounds::from_rect(Rect::new(0.0, 0.0, width, height)));
        let mut matrix = IDENTITY;
        let mut group_depth = None;
        let mut stats = FrameStats::default();
        for (index, cmd) in list.commands().iter().enumerate() {
            let next = offsets.get(groups.len()).filter(|entry| entry.0 == index);
            if next.is_some() && !matches!(cmd, DrawCmd::PushTransform(_)) {
                return Err(RenderError::InvalidDrawPayload);
            }
            let snap = screen_snap(scale, matrix, list.pixel_origin());
            match *cmd {
                DrawCmd::PushTransform(id) if group_depth.is_none() => {
                    if list.transform_snap(id) != Some(fret_render::SnapMode::Pixel) {
                        return Err(RenderError::UnsupportedDrawCommand);
                    }
                    let anchor = pure_translation_xy(
                        *list.transform(id).ok_or(RenderError::InvalidDrawPayload)?,
                    )
                    .ok_or(RenderError::UnsupportedDrawCommand)?;
                    let parent = [matrix[3][0], matrix[3][1]];
                    if let Some(&(_, offset)) = next {
                        let group = ScrollGroup {
                            command: index,
                            parent,
                            anchor,
                        };
                        let word = group
                            .offset_word(offset, scale)
                            .ok_or(RenderError::InvalidDrawPayload)?;
                        self.instances.set_scroll_offset(groups.len(), word);
                        groups.push(group);
                        group_depth = Some(self.transform_stack.len() + 1);
                    }
                    let mut world = IDENTITY;
                    world[3][0] = parent[0] + anchor[0];
                    world[3][1] = parent[1] + anchor[1];
                    if !world[3].into_iter().all(f32::is_finite) {
                        return Err(RenderError::InvalidDrawPayload);
                    }
                    self.transform_stack
                        .push((matrix, None, fret_render::SnapMode::Pixel));
                    matrix = world;
                }
                DrawCmd::PopTransform => {
                    if group_depth == Some(self.transform_stack.len()) {
                        group_depth = None;
                    }
                    matrix = self
                        .transform_stack
                        .pop()
                        .ok_or(RenderError::UnbalancedDrawList)?
                        .0;
                }
                DrawCmd::PushClip(clip_shape) if group_depth.is_none() => {
                    self.clips.push((clip, clip));
                    clip = self.clip_shape(
                        clip,
                        list.resolve_clip(clip_shape, snap)
                            .ok_or(RenderError::InvalidDrawPayload)?,
                        matrix,
                        None,
                        Some(scale),
                        pass.signature.admission.max_clip_paths,
                    )?;
                    stats.clip_changes += 1;
                }
                DrawCmd::PopClip if group_depth.is_none() => {
                    (clip, _) = self.clips.pop().ok_or(RenderError::UnbalancedDrawList)?;
                    stats.clip_changes += 1;
                }
                DrawCmd::SdfQuad {
                    bounds,
                    fill,
                    border_width,
                    paint,
                    opacity,
                } => {
                    let gradient = quad_gradient(list, paint)?;
                    let pattern = paint
                        .map(|id| list.quad_pattern(id).ok_or(RenderError::InvalidDrawPayload))
                        .transpose()?
                        .unwrap_or_default();
                    let paint = paint
                        .map(|id| {
                            list.quad_paint(id)
                                .copied()
                                .ok_or(RenderError::InvalidDrawPayload)
                        })
                        .transpose()?
                        .unwrap_or_default();
                    if paint.decoration.is_some() || !pattern.is_solid() {
                        return Err(RenderError::UnsupportedDrawCommand);
                    }
                    let moving = group_depth.is_some();
                    let folded_static = if !moving {
                        let offset = [matrix[3][0], matrix[3][1]];
                        if snap.is_some() {
                            Some(snap_translated_rect(
                                bounds,
                                offset,
                                scale,
                                list.pixel_origin(),
                            ))
                        } else {
                            Some(super::snap::shift_rect(bounds, offset))
                        }
                    } else {
                        None
                    };
                    let snapped = snap.map_or(bounds, |snap| snap.rect(bounds));
                    let border_width = snap.map_or(border_width, |snap| snap.border(border_width));
                    let style = quad_style::pack_quad_style(
                        paint.border_color,
                        border_width,
                        paint.corners,
                        opacity,
                        None,
                        quad_style::QuadRasterStyle {
                            snap,
                            projected: moving,
                            subpixel_edges: false,
                            indexed_gradient: gradient.is_some(),
                            corner_smoothing: paint.corner_smoothing,
                            pattern,
                        },
                    );
                    let swept = |bounds: Bounds, margin: [f32; 2]| {
                        Bounds {
                            min: std::array::from_fn(|axis| {
                                bounds.min[axis] + matrix[3][axis] - margin[axis]
                            }),
                            max: std::array::from_fn(|axis| {
                                bounds.max[axis] + matrix[3][axis] + margin[axis]
                            }),
                        }
                        .intersection(clip.rect)
                    };
                    let (local, visible) = if let Some(surface_bounds) = folded_static {
                        let Some(surface_padded) =
                            style.padded_bounds(surface_bounds, scale, &IDENTITY)
                        else {
                            continue;
                        };
                        (surface_padded, surface_padded.intersection(clip.rect))
                    } else {
                        let Some(local) = style.padded_bounds(snapped, scale, &matrix) else {
                            continue;
                        };
                        let overscan = (SCROLL_OVERSCAN + 2.0) / scale;
                        (local, swept(local, [overscan; 2]))
                    };
                    if visible.is_empty() {
                        continue;
                    }
                    let ordering = if moving {
                        // Bound the full expansion allowed by pad_projected_vertex in sdf_quad.wgsl
                        // so replaying into a shrunk viewport never mis-orders overlap or elides clips.
                        let overscan = (SCROLL_OVERSCAN + 2.0) / scale;
                        let [pad_x, pad_y] = [snapped.width, snapped.height]
                            .map(|size| overscan + (size * 0.25).clamp(1.0, 32.0));
                        swept(Bounds::from_rect(snapped), [pad_x, pad_y])
                    } else {
                        visible
                    };
                    let pipeline = quad_pipeline(style.effects, gradient);
                    let mut effects = style.effects;
                    let clip_rect = clip.rect;
                    let (bounds, group, clip) = if moving {
                        let edges = [
                            bounds.x,
                            bounds.y,
                            bounds.x + bounds.width,
                            bounds.y + bounds.height,
                        ];
                        let (high, low) = split_scroll_pixels(edges, scale);
                        if !high.into_iter().all(f32::is_finite) {
                            return Err(RenderError::InvalidDrawPayload);
                        }
                        effects[0] = f32::from_bits(self.instances.extra(&low));
                        (
                            bytemuck::cast(high),
                            groups.len() as u32,
                            self.materialize_clip(clip.chain),
                        )
                    } else {
                        (
                            folded_static.expect("static scroll quad bounds"),
                            0,
                            self.materialize_clip_for_bounds(clip, ordering),
                        )
                    };
                    let contour = style
                        .contour
                        .as_ref()
                        .map_or(0, |record| self.instances.extra(record));
                    let key = BatchKey::new(Draw(pipeline), 0);
                    self.batcher
                        .push_with_visible_bounds(key, ordering, visible);
                    self.instances.push(&QuadInstance {
                        bounds,
                        fill: QuadInstance::fill_word(fill, gradient),
                        effects,
                        meta: [clip, contour, 0, group],
                    });
                    if moving {
                        coverage_quads.push(ScrollCoverageQuad {
                            group: group - 1,
                            local,
                            clip: clip_rect,
                        });
                    } else if let Some(pixels) =
                        PixelRegion::crop(visible, scale, pass.pixel_extent)
                    {
                        *static_shaded_pixels =
                            static_shaded_pixels.saturating_add(pixel_area(pixels.size));
                    }
                    stats.quad_instances += 1;
                }
                _ => return Err(RenderError::UnsupportedDrawCommand),
            }
        }
        if !self.clips.is_empty() || !self.transform_stack.is_empty() {
            return Err(RenderError::UnbalancedDrawList);
        }
        if groups.len() != offsets.len() {
            return Err(RenderError::InvalidDrawPayload);
        }
        self.shaded_pixels = scroll_shaded_pixels(
            *static_shaded_pixels,
            groups,
            coverage_quads,
            offsets,
            scale,
            pass.pixel_extent,
        );
        stats.set_draw_coverage(pass.pixel_extent, self.shaded_pixels);
        Ok(stats)
    }
}

#[test]
fn prepare_config_accepts_local_inputs_in_helpers() {
    use fret_render::{ProfileEvent, RecordingProfiler, font_resolver};

    fn refine_prepare(config: PrepareConfig<'_>) {
        let mut profiler = RecordingProfiler::default();
        let fonts = font_resolver(|_| None);
        let offsets = [(0, [2.0, 3.0])];
        let (inputs, guard) = config
            .with_profiler(&mut profiler)
            .with_fonts(&fonts)
            .with_scroll_offsets(&offsets)
            .enter_prepare();
        assert!(inputs.fonts.is_some());
        assert_eq!(inputs.scroll_offsets, offsets);
        assert_eq!(inputs.attachment_extent, Some([16; 2]));
        drop(guard);
        assert_eq!(
            profiler.events(),
            [
                ProfileEvent::Enter(ProfileSpan::Prepare),
                ProfileEvent::Exit(ProfileSpan::Prepare)
            ]
        );
    }

    refine_prepare(PrepareConfig::new().with_attachment_extent([16; 2]));
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn moving_hud_rebuilds_exact_batches_without_allocating_after_warmup() {
    use fret_render::{ClipShape, Color, Corners, QuadPaint, SnapMode};

    let (adapter, device, queue) = super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm)
        .with_depth_format(wgpu::TextureFormat::Depth32Float);
    let surface = UiSurface::Offscreen {
        width: 1280.,
        height: 800.,
        scale_factor: 1.,
    };
    let (mut glyph, fonts) = test_glyph_and_fonts();
    glyph.key.size_px_q4 = 16 * 16;
    glyph.y = 18.;
    let digits: [_; 6] = std::array::from_fn(|i| fret_render::PositionedGlyph {
        x: i as f32 * 16.,
        ..glyph
    });
    let mut list = DrawList::new();
    let mut expected = [None, None];
    for frame in 0..36 {
        // Alternate two moving snapshots. Keep the scope, force a new list revision.
        let phase = frame % 2;
        list.clear();
        list.push_quad(
            Rect::new(0., 0., 1280., 220.),
            Color::BLACK,
            Default::default(),
            1.,
            Default::default(),
        );
        for i in 0..40 {
            let x = (i % 5) as f32 * 250.;
            let y = (i / 5) as f32 * 25.;
            list.push_glyph_run_at(&digits[..5 + usize::from(i < 25)], Color::WHITE, (x, y));
            list.push_quad(
                Rect::new(x + 110., y, 80. + phase as f32, 8.),
                Color::WHITE,
                Default::default(),
                1.,
                QuadPaint::default().with(|p| p.corners = Corners::all(4.)),
            );
        }
        for i in 0..128 {
            let mut matrix = IDENTITY;
            matrix[3][0] = (i % 16) as f32 * 77. + phase as f32 + 0.25;
            matrix[3][1] = 260. + (i / 16) as f32 * 66. + 0.5;
            list.push_transform_with_snap(matrix, SnapMode::Preserve);
            list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
                0., 0., 46., 24.,
            ))));
            list.push_glyph_run(&digits[..3], Color::WHITE);
            list.push(DrawCmd::PopClip);
            list.push(DrawCmd::PopTransform);
        }
        if frame < 2 {
            // Unknown summaries must use the general overlap tree. Capture one
            // reference per phase including all uploaded words and trace bounds.
            let _ = list.commands_mut();
        }
        let before = renderer.collections;
        let actual = allocation_counter::measure(|| {
            let stats = renderer
                .prepare_with_resolver(&mut state, &queue, &list, target, surface, &fonts)
                .unwrap();
            assert_eq!(
                (
                    stats.glyph_instances,
                    stats.quad_instances,
                    stats.clip_changes,
                    stats.draw_calls
                ),
                (609, 41, 256, 3)
            );
            assert!(stats.instance_upload_bytes > 0);
            if frame > 0 {
                assert_eq!(
                    (stats.atlas_rasterizations, stats.atlas_upload_bytes),
                    (0, 0)
                );
            }
        });
        assert_eq!(renderer.collections, before + 1);
        assert_eq!(state.glyph_pins.pages.len(), 1);
        let geometry = &state.geometry;
        assert_eq!(geometry.transforms, [IDENTITY]);
        assert_eq!(geometry.gpu_clips.len(), 128);
        let batcher = &geometry.batcher;
        let batches = batcher
            .batches
            .iter()
            .map(|b| (b.key.op, b.start, b.end))
            .collect::<Vec<_>>();
        assert_eq!(
            batches,
            [
                (Draw(DrawPipeline::SimpleQuad), 0, 1),
                (Draw(DrawPipeline::Quad), 1, 41),
                (Draw(DrawPipeline::Glyph(0)), 41, 650)
            ]
        );
        let buffers = &state.frame_buffers;
        let uploads = &buffers.uploads;
        let snapshot = (
            uploads.instances.words.clone(),
            uploads.clips.words.clone(),
            batcher.permutation.clone(),
            batcher.trace().collect::<Vec<_>>(),
        );
        assert_eq!(
            &snapshot,
            expected[phase].get_or_insert_with(|| snapshot.clone())
        );
        queue.submit([]);
        // Replay precisely the same raw queue writes, excluding all Fret work.
        let raw = allocation_counter::measure(|| {
            upload_ranges(buffers, &mut |buffer, offset, bytes| {
                queue
                    .write_buffer_with(buffer, offset, NonZeroU64::new(bytes.len() as u64).unwrap())
                    .unwrap()
                    .slice(..)
                    .copy_from_slice(bytes);
                Ok(())
            })
            .unwrap();
        });
        queue.submit([]);
        if frame >= 4 {
            assert_eq!(
                (actual.count_total, actual.bytes_total),
                (raw.count_total, raw.bytes_total),
                "HUD frame {frame}"
            );
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn resize_diffs_confirmed_words_but_rewrites_abandoned_or_replaced_buffers() {
    use fret_render::{ClipShape, Color, Rect};
    let (adapter, device, queue) = super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let mut list = DrawList::new();
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        0., 0., 100., 100.,
    ))));
    let append = |list: &mut DrawList| {
        for index in 0..4096 {
            list.push_quad(
                Rect::new((index % 64) as f32, (index / 64) as f32, 1., 1.),
                Color::WHITE,
                Default::default(),
                1.,
                Default::default(),
            );
        }
    };
    append(&mut list);
    list.push(DrawCmd::PopClip);
    let surface = |width| UiSurface::Offscreen {
        width,
        height: 128.,
        scale_factor: 1.,
    };
    let first = renderer
        .prepare(&mut state, &queue, &list, target, surface(128.))
        .unwrap();
    assert!(first.instance_upload_bytes > 128 * 1024);
    let resized = renderer
        .prepare(&mut state, &queue, &list, target, surface(129.))
        .unwrap();
    assert_eq!(
        state.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Miss(
            PrepareFallbackReason::SurfaceChanged
        ))
    );
    assert_eq!(resized.instance_upload_bytes, 0);
    let DrawCmd::SdfQuad { fill, .. } = &mut list.commands_mut()[4096] else {
        unreachable!()
    };
    *fill = Color::BLACK;
    let mut belt = wgpu::util::StagingBelt::new(device.clone(), 1024);
    let mut encoder = device.create_command_encoder(&Default::default());
    let token = renderer
        .prepare_staged(
            &mut state,
            &list,
            target,
            surface(130.),
            InstanceUpload::new(&queue, &mut encoder, &mut belt),
            PrepareConfig::new(),
        )
        .unwrap();
    assert_eq!(token.stats().instance_upload_bytes, 16);
    token.abort();
    drop(encoder);
    let retry = renderer
        .prepare(&mut state, &queue, &list, target, surface(131.))
        .unwrap();
    assert_eq!(retry.instance_upload_bytes, first.instance_upload_bytes);
    assert_eq!(
        state.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Miss(
            PrepareFallbackReason::StagingNotSubmitted
        ))
    );
    append(&mut list);
    let grown = renderer
        .prepare(&mut state, &queue, &list, target, surface(132.))
        .unwrap();
    assert_eq!(grown.instance_upload_bytes, 8192 * 64);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn warmed_hud_fill_update_reuses_batch_and_upload_storage() {
    use crate::{StagingRing, staging::tests::RawCopyBaseline};
    use fret_render::{Color, Rect};

    const SIDE: usize = 100;
    const QUADS: usize = SIDE * SIDE;
    const SAMPLES: usize = 200;
    let (adapter, device, queue) = super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm)
        .with_depth_format(wgpu::TextureFormat::Depth32Float);
    let surface = UiSurface::Offscreen {
        width: 800.0,
        height: 800.0,
        scale_factor: 1.0,
    };
    let mut list = DrawList::new();
    for index in 0..QUADS {
        list.push_quad(
            Rect::new(
                (index % SIDE) as f32 * 8.0,
                (index / SIDE) as f32 * 8.0,
                8.0,
                8.0,
            ),
            Color::BLACK,
            Default::default(),
            1.0,
            Default::default(),
        );
    }
    let mut ring = StagingRing::new(&device);
    let mut frame = |state: &mut UiPassState, ring: &mut StagingRing, color| {
        let DrawCmd::SdfQuad { fill, .. } = &mut list.commands_mut()[QUADS - 1] else {
            unreachable!();
        };
        *fill = color;
        let mut encoder = device.create_command_encoder(&Default::default());
        ring.begin_frame().unwrap();
        let token = renderer
            .prepare_with_ring(
                state,
                &list,
                target,
                surface,
                &fret_render::font_resolver(|_| None),
                FrameRingUpload::new(&mut encoder, ring),
            )
            .unwrap();
        let stats = token.stats();
        ring.finish(&mut encoder).unwrap();
        queue.submit([encoder.finish()]);
        token.confirm_submitted();
        ring.recall().unwrap();
        assert_eq!((stats.quad_instances, stats.draw_calls), (QUADS as u32, 1));
        stats.instance_upload_bytes
    };
    frame(&mut state, &mut ring, Color::BLACK);
    assert_eq!(frame(&mut state, &mut ring, Color::WHITE), 16);
    let dst = state.frame_buffers.instances.clone();
    let (offset, bytes) = {
        let mut writes = state.frame_buffers.uploads.instances.writes();
        let (offset, bytes) = writes.next().unwrap();
        let bytes: [u8; 16] = bytes.try_into().unwrap();
        assert!(writes.next().is_none());
        (offset, bytes)
    };
    let baseline = RawCopyBaseline::for_warm_chunk(&ring);
    let raw_frame = || baseline.frame(&device, &queue, (&dst, offset), &bytes);
    raw_frame();
    for sample in 0..SAMPLES {
        let raw = allocation_counter::measure(raw_frame);
        let actual = allocation_counter::measure(|| {
            let fill = if sample.is_multiple_of(2) {
                Color::BLACK
            } else {
                Color::WHITE
            };
            assert_eq!(frame(&mut state, &mut ring, fill), 16);
        });
        assert_eq!(actual.bytes_total, raw.bytes_total, "HUD frame {sample}");
        assert_eq!(actual.count_total, raw.count_total, "HUD frame {sample}");
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
fn test_glyph_and_fonts() -> (fret_render::PositionedGlyph, impl FontResolver) {
    use fret_render::{FontSource, GlyphKey, PositionedGlyph, font_resolver};
    use skrifa::{FontRef, MetadataProvider};
    let data = font_test_data::AHEM;
    let fonts = font_resolver(move |_| Some(FontSource::new(data, 0, &[], false, None)));
    let glyph = PositionedGlyph {
        key: GlyphKey {
            font_id: 0,
            glyph_id: FontRef::from_index(data, 0)
                .unwrap()
                .charmap()
                .map('A')
                .unwrap()
                .to_u32() as u16,
            size_px_q4: 24 * 16,
        },
        x: 8.,
        y: 48.,
    };
    (glyph, fonts)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn prepare_observation_is_call_scoped_even_when_callbacks_unwind() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    #[derive(Debug, Default)]
    struct Trace(AtomicUsize);
    impl crate::GpuStartupObserver for Trace {
        fn renderer_started(&self) {}
        fn submit_started(&self) {}
        fn submit_finished(&self) {}
        fn prepare_target(&self, _: PassTargetKey) {
            if self.0.fetch_add(1, Relaxed) == 0 {
                panic!("first prepare");
            }
        }
    }
    let (adapter, device, queue) = super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let trace = Trace::default();
    let list = DrawList::new();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let surface = UiSurface::Offscreen {
        width: 16.,
        height: 16.,
        scale_factor: 1.,
    };
    let mut ring = crate::StagingRing::new(&device);
    let mut encoder = device.create_command_encoder(&Default::default());
    ring.begin_frame().unwrap();
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _ = renderer.prepare_ring(
                &mut state,
                &list,
                target,
                surface,
                FrameRingUpload::new(&mut encoder, &mut ring),
                PrepareConfig::new().with_startup_observer(&trace),
            );
        }))
        .is_err()
    );
    ring.abort_unsubmitted();
    renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            target,
            surface,
            PrepareConfig::new(),
        )
        .unwrap();
    assert_eq!(trace.0.load(Relaxed), 1);
    renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            target,
            surface,
            PrepareConfig::new().with_startup_observer(&trace),
        )
        .unwrap();
    ring.begin_frame().unwrap();
    drop(
        renderer
            .prepare_ring(
                &mut state,
                &list,
                target,
                surface,
                FrameRingUpload::new(&mut encoder, &mut ring),
                PrepareConfig::new(),
            )
            .unwrap(),
    );
    assert_eq!(trace.0.load(Relaxed), 2);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn world_space_destination_read_prefix_uses_filtered_raster_glyphs() {
    use fret_render::{Color, GlyphRunSource, TextRenderMode};
    let (adapter, device, queue) = super::noop_device();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm)
        .with_depth_format(wgpu::TextureFormat::Depth32Float);
    let surface = UiSurface::WorldSpace3D {
        width: 64.,
        height: 64.,
        pixels_per_unit: 1.,
        raster_scale: 1.,
        model_matrix: IDENTITY,
    };
    let (glyph, fonts) = test_glyph_and_fonts();
    let mut list = DrawList::new();
    list.append_glyphs_at(&[glyph], [0.; 2]);
    list.push_glyph_pass(
        GlyphRunSource::Text { start: 0, count: 1 },
        Color::WHITE,
        [0.; 2],
        0.,
    );
    let bounds = Rect::new(0., 0., 64., 64.);
    list.push(DrawCmd::PushLayer {
        bounds,
        blend_mode: BlendMode::Difference,
        opacity: 1.,
        effect: None,
    });
    list.push_quad(
        bounds,
        Color::WHITE,
        Default::default(),
        1.,
        Default::default(),
    );
    list.push(DrawCmd::PopLayer);
    for mode in [
        TextRenderMode::Coverage,
        TextRenderMode::PixelCrisp {
            base_ppem: 16,
            world_aa: true,
        },
    ] {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut state = renderer.create_pass_state();
        renderer
            .prepare_with(
                &mut state,
                &queue,
                &list,
                target,
                surface,
                PrepareConfig::new()
                    .with_fonts(&fonts)
                    .with_text_render_mode(mode),
            )
            .unwrap();
        for key in [target, target.backdrop_prefix()] {
            let pipelines = &renderer.pipelines[&key];
            assert!(pipelines.glyph.get().is_some(), "{key:?} {mode:?}");
            assert!(pipelines.simple_glyph.get().is_none());
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn first_rect_and_text_prepare_builds_only_the_requested_pipelines() {
    use fret_render::{Color, GlyphRunSource};

    let (adapter, device, queue) = super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let modules = |renderer: &WgpuUiRenderer| {
        renderer
            .shaders
            .shaders
            .each_ref()
            .map(|module| module.get().is_some())
    };
    assert_eq!(modules(&renderer), [false; 6]);
    assert!(renderer.pipelines.is_empty());
    assert!(renderer.layer_pipelines.is_empty());
    assert!(renderer.backdrop_pipelines.is_none());

    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let surface = UiSurface::Offscreen {
        width: 64.,
        height: 64.,
        scale_factor: 1.,
    };
    let (glyph, fonts) = test_glyph_and_fonts();
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0., 0., 64., 64.),
        Color::BLACK,
        Default::default(),
        1.,
        Default::default(),
    );
    list.append_glyphs_at(&[glyph], [0.; 2]);
    list.push_glyph_pass(
        GlyphRunSource::Text { start: 0, count: 1 },
        Color::WHITE,
        [0.; 2],
        0.,
    );
    let mut state = renderer.create_pass_state();
    renderer
        .prepare_with_resolver(&mut state, &queue, &list, target, surface, &fonts)
        .unwrap();

    assert_eq!(modules(&renderer), [true, false, false, false, false, true]);
    assert_eq!(renderer.pipelines.len(), 1);
    let pipelines = &renderer.pipelines[&target];
    assert!(pipelines.simple_quad.get().is_some());
    assert!(pipelines.simple_glyph.get().is_some());
    assert!(pipelines.glyph.get().is_none());
    assert!(pipelines.quad.get().is_none());
    assert!(pipelines.sprite.get().is_none());
    assert!(pipelines.distance_glyph.get().is_none());
    assert!(pipelines.external.get().is_none());
    assert!(
        pipelines
            .paint
            .iter()
            .all(|pipeline| pipeline.get().is_none())
    );
    assert!(renderer.layer_pipelines.is_empty());
    assert!(renderer.backdrop_pipelines.is_none());
    assert!(
        renderer
            .shaders
            .srgb_blits
            .iter()
            .all(|blit| blit.get().is_none())
    );
    assert!(state.layers.is_none() && state.backdrop.is_none());
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn reuse_reclaims_over_budget_private_pages_after_inflight_pins_release() {
    use fret_render::{Color, GlyphRunSource};
    let (adapter, device, queue) = super::noop_device();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let surface = UiSurface::Offscreen {
        width: 128.,
        height: 128.,
        scale_factor: 1.,
    };
    let (glyph, fonts) = test_glyph_and_fonts();
    let mut list = DrawList::new();
    list.append_glyphs_at(&[glyph], [0.; 2]);
    list.push_glyph_pass(
        GlyphRunSource::PrivateText { start: 0, count: 1 },
        Color::WHITE,
        [0.; 2],
        0.,
    );
    let empty = DrawList::new();
    for sandbox in [true, false] {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        renderer.set_gpu_admission_limits(super::GpuAdmissionLimits {
            max_glyph_evictions_per_frame: 0,
            ..Default::default()
        });
        let mut state = if sandbox {
            renderer.create_sandbox_pass_state(Default::default())
        } else {
            renderer.create_pass_state()
        };
        let stats = renderer
            .prepare_with_resolver(&mut state, &queue, &list, target, surface, &fonts)
            .unwrap();
        assert_eq!(stats.private_atlas_pages, 1);
        let inflight = Arc::clone(&state.glyph_pins);
        renderer.set_private_glyph_atlas_budget(crate::GlyphAtlasBudget::new(0, 0));
        for _ in 0..2 {
            let pinned = renderer
                .prepare(&mut state, &queue, &empty, target, surface)
                .unwrap();
            assert_eq!(pinned.private_atlas_bytes, stats.private_atlas_bytes);
            assert_eq!(pinned.peak_vram_estimate_bytes, stats.private_atlas_bytes);
        }
        assert_eq!(
            state.prepare_reuse_outcome(),
            Some(PrepareReuseOutcome::Hit)
        );
        drop(inflight);
        let freed = renderer
            .prepare(&mut state, &queue, &empty, target, surface)
            .unwrap();
        assert_eq!(
            state.prepare_reuse_outcome(),
            Some(PrepareReuseOutcome::Hit)
        );
        assert_eq!(
            (
                freed.private_atlas_pages,
                freed.private_atlas_bytes,
                freed.peak_vram_estimate_bytes
            ),
            (0, 0, 0)
        );
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn common_decorations_promote_the_whole_target_once_in_either_order() {
    use fret_render::{
        BackgroundClip, BoxShadow, Color, Corners, Gradient, GradientColorSpace, GradientStop,
        QuadDecoration, QuadPaint,
    };
    let (adapter, device, queue) = super::noop_device();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let surface = UiSurface::Offscreen {
        width: 96.,
        height: 64.,
        scale_factor: 1.,
    };
    let shadow = BoxShadow::default().with_blur(3.).with_color(Color::BLACK);
    let outer = QuadDecoration::default().with(|d| d.shadows.push(shadow));
    let padding =
        QuadDecoration::default().with(|d| d.background_clip = BackgroundClip::PaddingBox);
    let gradient = QuadDecoration::default().with(|d| {
        d.gradient = Some(Gradient::Linear {
            angle: 0.,
            color_space: GradientColorSpace::Oklab,
            stops: [
                GradientStop {
                    offset: 0.,
                    color: Color::WHITE,
                },
                GradientStop {
                    offset: 1.,
                    color: Color::BLACK,
                },
            ]
            .into_iter()
            .collect(),
        });
    });
    let inset = QuadDecoration::default().with(|d| d.shadows.push(shadow.with_inset(true)));
    let stacked = QuadDecoration::default().with(|d| d.shadows.extend([shadow, shadow]));
    let outline = QuadDecoration::default().with(|d| {
        d.ring_width = 2.;
        d.ring_offset = -2.;
        d.ring_color = Color::WHITE;
    });
    let offset = outline.clone().with(|d| d.ring_offset = -1.);
    for (styles, expected) in [
        ([&gradient, &outline, &padding], "flat"),
        ([&outline, &gradient, &offset], "full"),
        ([&outer, &padding, &gradient], "decorated"),
        ([&gradient, &padding, &outer], "decorated"),
        ([&inset, &padding, &outer], "full"),
        ([&outer, &gradient, &stacked], "full"),
    ] {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut state = renderer.create_pass_state();
        let mut list = DrawList::new();
        for style in styles {
            let id = list.push_decoration(style);
            list.push_quad(
                Rect::new(4., 4., 32., 32.),
                Color::BLACK,
                Default::default(),
                1.,
                QuadPaint::default().with(|q| {
                    q.corners = Corners::all(3.);
                    q.decoration = Some(id);
                }),
            );
        }
        renderer
            .prepare(&mut state, &queue, &list, target, surface)
            .unwrap();
        let set = &renderer.pipelines[&target];
        assert!(set.rounded_quad.get().is_none() && set.shadow_quad.get().is_none());
        assert_eq!(set.decorated_flat.get().is_some(), expected == "flat");
        assert_eq!(set.decorated_quad.get().is_some(), expected == "decorated");
        assert_eq!(set.quad.get().is_some(), expected == "full");
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn active_border_colors_and_shadows_select_one_contour_pipeline() {
    use fret_render::{
        BorderColors, BorderWidths, BoxShadow, Color, Corners, QuadDecoration, QuadPaint,
    };

    let (adapter, device, queue) = super::noop_device();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let surface = UiSurface::Offscreen {
        width: 96.,
        height: 64.,
        scale_factor: 1.,
    };
    let colors = BorderColors {
        bottom: Color::WHITE,
        ..BorderColors::uniform(Color::BLACK)
    };
    for (widths, shadow, full) in [
        ([0.; 4], false, false),
        ([0., 0., 0., 2.], false, false),
        ([2., 0., 1., 0.], false, false),
        ([2., 0., 0., 2.], false, true),
        ([0., 0., 0., 2.], true, false),
        ([2., 0., 0., 2.], true, true),
    ] {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut state = renderer.create_pass_state();
        let mut list = DrawList::new();
        let has_border = widths != [0.; 4];
        let id = list
            .push_decoration(&QuadDecoration::default().with(|d| d.border_colors = Some(colors)));
        list.push_quad(
            Rect::new(4., 4., 32., 32.),
            Color::BLACK,
            BorderWidths(widths),
            1.,
            QuadPaint::default().with(|q| {
                if has_border {
                    q.corners = Corners::all(4.);
                }
                q.decoration = Some(id);
            }),
        );
        if shadow {
            let id = list.push_decoration(&QuadDecoration::default().with(|d| {
                d.shadows
                    .push(BoxShadow::default().with_blur(3.).with_color(Color::BLACK));
            }));
            list.push_quad(
                Rect::new(48., 4., 32., 32.),
                Color::WHITE,
                Default::default(),
                1.,
                QuadPaint::default().with(|q| q.decoration = Some(id)),
            );
        }
        renderer
            .prepare(&mut state, &queue, &list, target, surface)
            .unwrap();
        let set = &renderer.pipelines[&target];
        assert_eq!(set.rounded_quad.get().is_some(), !full && !shadow);
        assert_eq!(set.shadow_quad.get().is_some(), !full && shadow);
        assert_eq!(set.quad.get().is_some(), full);
        assert!(set.simple_quad.get().is_none());
        if !shadow {
            let words = &state.frame_buffers.uploads.instances.words;
            assert_eq!(words[3][2] != 0, full);
            assert_eq!(
                words.len() - state.geometry.instances.extra_start() as usize,
                3 * usize::from(has_border) + 6 * usize::from(full)
            );
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn shared_host_rect_matches_separately_resolved_paint_and_ring_clips() {
    use fret_render::{ClipShape, Color, QuadDecoration, QuadPaint};

    let (adapter, device, queue) = super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let surface = UiSurface::Offscreen {
        width: 64.,
        height: 64.,
        scale_factor: 1.,
    };
    let mut prepare = |separate: bool| {
        let mut list = DrawList::new();
        if separate {
            // Narrow only the paint parent. The inner hard clip still fits entirely inside.
            list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
                4., 4., 56., 56.,
            ))));
        }
        list.push(DrawCmd::PushClip(ClipShape::host_rect(Rect::new(
            8., 8., 48., 48.,
        ))));
        let decoration = list.push_decoration(&QuadDecoration::default().with(|d| {
            d.ring_width = 2.;
            d.ring_color = Color::WHITE;
        }));
        list.push_quad(
            Rect::new(6., 6., 32., 32.),
            Color::BLACK,
            Default::default(),
            1.,
            QuadPaint::default().with(|p| p.decoration = Some(decoration)),
        );
        list.push(DrawCmd::PopClip);
        if separate {
            list.push(DrawCmd::PopClip);
        }
        let mut state = renderer.create_pass_state();
        let stats = renderer
            .prepare(&mut state, &queue, &list, target, surface)
            .unwrap();
        assert_eq!(stats.quad_instances, 1);
        let clips = &state.geometry.gpu_clips;
        let [paint, _, _, ring] = state.frame_buffers.uploads.instances.words[3];
        assert_eq!(clips.len(), if separate { 2 } else { 1 });
        assert_eq!(paint != ring, separate);
        [paint, ring].map(|id| clips[(id - 1) as usize])
    };
    let shared = prepare(false);
    let reference = prepare(true);
    assert_eq!(bytemuck::bytes_of(&shared), bytemuck::bytes_of(&reference));
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn clipped_layer_with_an_icon_collects_once_when_admission_fits() {
    use fret_render::{ClipShape, Color, Corners, Icon, IconPath, IconStyle, Rect};

    let (adapter, device, queue) = super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let format = wgpu::TextureFormat::Rgba16Float;
    let target = PassTargetKey::new(format);
    renderer.capabilities.isolated_layer_format = Some(format);
    renderer
        .pipelines
        .insert(target, super::PipelineSet::default());
    let mut state = renderer.create_pass_state();
    let surface = UiSurface::Offscreen {
        width: 128.0,
        height: 128.0,
        scale_factor: 1.0,
    };
    let bounds = Rect::new(8.0, 8.0, 64.0, 64.0);
    let mut list = DrawList::new();
    list.push(fret_render::DrawCmd::PushClip(ClipShape::new(
        bounds,
        Corners::all(4.0),
    )));
    list.push(fret_render::DrawCmd::PushLayer {
        bounds,
        opacity: 0.5,
        blend_mode: BlendMode::SrcOver,
        effect: None,
    });
    list.push_icon(
        &Icon::new([IconPath::new("M2 2H22V22H2Z", IconStyle::Fill)]),
        Rect::new(16.0, 16.0, 24.0, 24.0),
        Color::WHITE,
    );
    list.push(fret_render::DrawCmd::PopLayer);
    list.push(fret_render::DrawCmd::PopClip);

    let stats = renderer
        .prepare(&mut state, &queue, &list, target, surface)
        .unwrap();
    assert_eq!((stats.glyph_instances, state.layer_count()), (1, 1));
    assert!(renderer.admission_geometry.transforms.is_empty());
    assert!(renderer.admission_geometry.clip_records.is_empty());

    renderer.set_gpu_admission_limits(super::GpuAdmissionLimits {
        max_clip_paths: 0,
        ..Default::default()
    });
    assert!(matches!(
        renderer.prepare(&mut state, &queue, &list, target, surface),
        Err(RenderError::GpuAdmissionExceeded {
            resource: super::GpuAdmissionResource::ClipPaths,
            requested: 1,
            limit: 0,
        })
    ));
    assert!(state.prepared.is_some());
    assert_eq!(state.last_stats(), stats);
    assert_eq!(state.layer_count(), 1);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn compositing_preflight_commits_glyphs_once_and_preserves_the_last_frame_on_rejection() {
    use fret_render::{Color, Icon, IconPath, IconStyle, LayerEffect, Rect, UvRect};
    let (adapter, device, queue) = super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let format = wgpu::TextureFormat::Rgba16Float;
    let target = PassTargetKey::new(format);
    renderer.capabilities.isolated_layer_format = Some(format);
    renderer
        .pipelines
        .insert(target, super::PipelineSet::default());
    let surface = UiSurface::Offscreen {
        width: 128.,
        height: 128.,
        scale_factor: 1.,
    };
    let mut state = renderer.create_pass_state();
    let texture = TextureId(4);
    renderer
        .register_external_texture(
            texture,
            crate::ExternalTextureDesc::from_texture(
                crate::test_support::texture(
                    &device,
                    8,
                    8,
                    format,
                    wgpu::TextureUsages::TEXTURE_BINDING,
                ),
                crate::ColorTransfer::Linear,
                crate::AlphaMode::Straight,
                crate::TextureSamplerDesc::LINEAR,
            ),
        )
        .unwrap();
    let (glyph, fonts) = test_glyph_and_fonts();
    let mut list = DrawList::new();
    let bounds = Rect::new(0., 0., 80., 80.);
    let effect = list.push_layer_effect(LayerEffect::default().with_blur(2.));
    list.push(DrawCmd::PushLayer {
        bounds,
        opacity: 1.,
        blend_mode: BlendMode::SrcOver,
        effect: Some(effect),
    });
    list.push_glyph_run(&[glyph], Color::WHITE);
    list.push_icon(
        &Icon::new([IconPath::new("M2 2H22V22H2Z", IconStyle::Fill)]),
        bounds,
        Color::WHITE,
    );
    list.push_external_texture(
        bounds,
        texture,
        UvRect::FULL,
        Color::WHITE,
        Default::default(),
    );
    list.push(DrawCmd::PopLayer);
    let stats = renderer
        .prepare_with_resolver(&mut state, &queue, &list, target, surface, &fonts)
        .unwrap();
    assert_eq!(
        (
            stats.glyph_instances,
            state.layer_count(),
            renderer.collections
        ),
        (2, 1, 1)
    );
    assert!(super::admission::needs_compositing_preflight(
        &list,
        state.prepared.as_ref().unwrap(),
        None,
        false
    ));
    // Only the layer barrier is needed to size the candidate, even with textures.
    assert_eq!(renderer.admission_geometry.instances.len(), 1);
    let pins = state.glyph_pins.clone();
    assert!(!pins.pages.is_empty());
    let binding = state.revisions.textures[&texture].binding.clone().unwrap();
    let transforms = state.geometry.transforms.as_ptr();
    let signature = state.prepared.as_ref().unwrap().signature;
    renderer.set_gpu_admission_limits(super::GpuAdmissionLimits {
        max_blur_radius: 1,
        ..Default::default()
    });
    let mut rejected = list.clone();
    rejected.commands_mut()[3] = DrawCmd::PopLayer;
    rejected.commands_mut()[4] = list.commands()[1].clone();
    assert!(matches!(
        renderer.prepare(&mut state, &queue, &rejected, target, surface),
        Err(RenderError::GpuAdmissionExceeded {
            resource: super::GpuAdmissionResource::BlurRadius,
            ..
        })
    ));
    assert_eq!(renderer.collections, 1);
    assert_eq!(state.prepared.as_ref().unwrap().signature, signature);
    assert_eq!(state.geometry.transforms.as_ptr(), transforms);
    assert!(Arc::ptr_eq(
        state.revisions.textures[&texture].binding.as_ref().unwrap(),
        &binding
    ));
    assert!(Arc::ptr_eq(&state.glyph_pins, &pins));
    assert_eq!(state.last_stats(), stats);
    renderer.set_gpu_admission_limits(Default::default());
    let allocations = allocation_counter::measure(|| {
        for _ in 0..32 {
            let stats = renderer
                .prepare(&mut state, &queue, &list, target, surface)
                .unwrap();
            assert_eq!(
                state.prepare_reuse_outcome(),
                Some(PrepareReuseOutcome::Hit)
            );
            assert_eq!(
                (stats.atlas_upload_bytes, stats.instance_upload_bytes),
                (0, 0)
            );
        }
    });
    assert_eq!(renderer.collections, 1);
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    drop(pins);
    let capacity = state.glyph_pins.pages.capacity();
    let release = allocation_counter::measure(|| state.release_prepared_atlas_pins());
    assert_eq!(release.count_total, 0, "{release:?}");
    assert!(state.glyph_pins.pages.is_empty());
    assert_eq!(state.glyph_pins.pages.capacity(), capacity);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn measure_preflight_matches_finiteness_hidden_render_slot_and_texture_overflow_parity() {
    use fret_render::{Color, LayerEffect, Rect, TexturePaint, UvRect};
    let (adapter, device, queue) = super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let format = wgpu::TextureFormat::Rgba16Float;
    let target = PassTargetKey::new(format);
    renderer.capabilities.isolated_layer_format = Some(format);
    renderer
        .pipelines
        .insert(target, super::PipelineSet::default());
    let surface = UiSurface::Offscreen {
        width: 128.,
        height: 128.,
        scale_factor: 1.,
    };
    let (glyph, fonts) = test_glyph_and_fonts();

    // 1. Non-finite quad inside an isolated layer must NOT inflate layer admission during probe.
    let mut non_finite = DrawList::new();
    non_finite.push(DrawCmd::PushLayer {
        opacity: 0.5,
        blend_mode: BlendMode::SrcOver,
        bounds: Rect::default(),
        effect: None,
    });
    non_finite.push_quad(
        Rect::new(0., 0., f32::INFINITY, 10.),
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    non_finite.push(DrawCmd::PopLayer);
    non_finite.push_glyph_run(&[glyph], Color::WHITE);
    renderer.set_gpu_admission_limits(super::GpuAdmissionLimits {
        max_isolated_layers: 0,
        ..Default::default()
    });
    let mut state = renderer.create_pass_state();
    renderer
        .prepare_with_resolver(&mut state, &queue, &non_finite, target, surface, &fonts)
        .unwrap();
    assert_eq!(state.layer_count(), 0);

    // 2. RenderSlot inside a root-level hidden layer must still report RenderSlotInIsolatedLayer
    //    even when followed by an over-budget blur and a glyph run.
    renderer.set_gpu_admission_limits(super::GpuAdmissionLimits {
        max_blur_radius: 1,
        ..Default::default()
    });
    let mut hidden_slot = DrawList::new();
    hidden_slot.push(DrawCmd::PushLayer {
        opacity: 0.0,
        blend_mode: BlendMode::SrcOver,
        bounds: Rect::new(0., 0., 64., 64.),
        effect: None,
    });
    hidden_slot.push(DrawCmd::RenderSlot {
        id: 4,
        bounds: Rect::new(0., 0., 32., 32.),
    });
    hidden_slot.push(DrawCmd::PopLayer);
    let blur = hidden_slot.push_layer_effect(LayerEffect::default().with_blur(4.));
    hidden_slot.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::SrcOver,
        bounds: Rect::new(0., 0., 64., 64.),
        effect: Some(blur),
    });
    hidden_slot.push_glyph_run(&[glyph], Color::WHITE);
    hidden_slot.push(DrawCmd::PopLayer);
    let err = renderer
        .prepare_with_resolver(&mut state, &queue, &hidden_slot, target, surface, &fonts)
        .unwrap_err();
    assert!(
        matches!(err, RenderError::RenderSlotInIsolatedLayer),
        "{err:?}"
    );

    // 3. > 32 distinct textures overflow summary and fall back cleanly on a public glyph frame.
    renderer.set_gpu_admission_limits(Default::default());
    let mut many_textures = DrawList::new();
    for id in 10..46_u32 {
        let tex = TextureId(id);
        renderer
            .register_external_texture(
                tex,
                crate::ExternalTextureDesc::from_texture(
                    crate::test_support::texture(
                        &device,
                        4,
                        4,
                        format,
                        wgpu::TextureUsages::TEXTURE_BINDING,
                    ),
                    crate::ColorTransfer::Linear,
                    crate::AlphaMode::Straight,
                    crate::TextureSamplerDesc::LINEAR,
                ),
            )
            .unwrap();
        many_textures.push_sprite(
            Rect::new(0., 0., 8., 8.),
            tex,
            UvRect::FULL,
            Color::WHITE,
            TexturePaint::default(),
        );
    }
    many_textures.push_glyph_run(&[glyph], Color::WHITE);
    assert!(many_textures.summary().unwrap().texture_ids().is_none());
    // Clipped UI below clip limit with no layers/blurs short-circuits preflight in O(1).
    let mut clipped = DrawList::new();
    clipped.push(DrawCmd::PushClip(fret_render::ClipShape::rect(Rect::new(
        0., 0., 64., 64.,
    ))));
    clipped.push_quad(
        Rect::new(0., 0., 32., 32.),
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    clipped.push(DrawCmd::PopClip);
    let stats = renderer
        .prepare_with_resolver(&mut state, &queue, &many_textures, target, surface, &fonts)
        .unwrap();
    assert_eq!(stats.sprite_instances, 36);
    assert!(!super::admission::needs_compositing_preflight(
        &clipped,
        state.prepared.as_ref().unwrap(),
        None,
        false
    ));
}
