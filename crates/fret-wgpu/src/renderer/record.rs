//! Record prepared batches into an externally owned pass.

use std::{
    any::Any,
    borrow::Cow,
    fmt,
    sync::{Arc, Mutex, PoisonError},
};

use fret_render::{BlendMode, ColorTransfer, Homography2d, Rect};
use rustc_hash::FxHashSet;

use super::indexed_paint::IndexedPaint;
use super::layers::RecordTarget;
use super::pass_view::PassView;
use super::snap::{project_material_scissor, screen_plane};
use super::uniforms::Globals;
use super::{
    BatchKey, BatchResources, Bounds, Draw, DrawPipeline, HardwareScissor, IDENTITY, Matrix,
    PassTargetKey, PreparedOp, PreparedPass, RenderError, UiPassState, WgpuUiRenderer, mul,
    ortho_projection,
};
use crate::debug_labels::{self, RenderPassDebugGroup};

/// Geometry and effective scissor for a caller draw at a render-slot command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderSlotCall {
    id: u32,
    bounds: Rect,
    scissor_px: [u32; 4],
    target: PassTargetKey,
    backdrop_prefix: bool,
}

impl RenderSlotCall {
    /// Describes a slot invocation with the effective scissor and target of this pass.
    #[must_use]
    pub const fn new(
        id: u32,
        bounds: Rect,
        scissor_px: [u32; 4],
        target: PassTargetKey,
        backdrop_prefix: bool,
    ) -> Self {
        Self {
            id,
            bounds,
            scissor_px,
            target,
            backdrop_prefix,
        }
    }

    /// Caller-assigned ID carried by the render slot command.
    pub const fn id(&self) -> u32 {
        self.id
    }

    /// The slot bounds in local draw-list coordinates.
    pub const fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Physical `[x, y, width, height]` already set on the pass. For shaped clips this is coarse.
    pub const fn scissor_px(&self) -> [u32; 4] {
        self.scissor_px
    }

    /// Attachment state the slot's pipeline must match, including during backdrop replay.
    pub const fn target(&self) -> PassTargetKey {
        self.target
    }

    /// Whether this invocation samples the slot for the backdrop.
    pub const fn backdrop_prefix(&self) -> bool {
        self.backdrop_prefix
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct RenderSlotEntry {
    pub(super) id: u32,
    pub(super) bounds: Rect,
    pub(super) visible: Bounds,
    pub(super) clip_rect: Bounds,
}

impl RenderSlotEntry {
    fn scissor(self, view: PassView, view_proj: Matrix, transform: Matrix) -> Option<[u32; 4]> {
        let visible = self.visible.as_rect();
        let [zx, zy, _, zw] = view_proj[2];
        let projected = if [zx, zy, zw] == [0.0; 3] {
            Homography2d::from_mat4_z0(view_proj).bounds(visible)?
        } else {
            let projected =
                Homography2d::from_mat4_z0(mul(view_proj, transform)).bounds(self.bounds)?;
            let mut plane = IDENTITY;
            if let Some(inverse) = Homography2d::from_mat4_z0(transform).inverse() {
                let depth = [transform[0][2], transform[1][2], transform[3][2]];
                for (index, column) in [0, 1, 3].into_iter().zip(inverse.0) {
                    plane[index][2] = depth.into_iter().zip(column).map(|(a, b)| a * b).sum();
                }
                let clip_bounds = if self.visible.is_empty() {
                    self.clip_rect.as_rect()
                } else {
                    visible
                };
                match Homography2d::from_mat4_z0(mul(view_proj, plane)).bounds(clip_bounds) {
                    Some(clip) => projected.intersection(clip)?,
                    None => projected,
                }
            } else {
                projected
            }
        };
        view.ndc_bounds_to_scissor(Bounds::from_rect(projected).as_array())
    }
}

type RenderSlotCallback<'callback, 'encoder> =
    dyn FnMut(RenderSlotCall, &mut wgpu::RenderPass<'encoder>) + 'callback;

pub(super) type CaptureSlots<'a> =
    dyn for<'pass> FnMut(RenderSlotCall, &mut wgpu::RenderPass<'pass>) + 'a;

/// Commands issued by Fret in one caller-owned pass, excluding render-slot callbacks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RecordStats {
    /// Actual draws, including second blend passes and excluding culled batches.
    pub draw_calls: u64,
    /// Bind-group writes by group index, including dynamic uniform offsets.
    pub bind_group_updates: [u64; 8],
    /// Render pipeline changes.
    pub pipeline_updates: u64,
    /// Hardware scissor writes, including restoration of caller state.
    pub scissor_updates: u64,
}

struct DrawCommands<'a, 'encoder> {
    pass: &'a mut wgpu::RenderPass<'encoder>,
    stats: &'a mut RecordStats,
    pipeline: Option<&'a wgpu::RenderPipeline>,
    texture: Option<Cow<'a, wgpu::BindGroup>>,
    marker: Option<&'static str>,
}

impl<'a> DrawCommands<'a, '_> {
    fn mark_batch(&mut self, op: PreparedOp) {
        let label = match op {
            Draw(DrawPipeline::SimpleQuad)
            | Draw(DrawPipeline::Quad)
            | Draw(DrawPipeline::GradientQuad) => debug_labels::MARKER_DRAW_QUADS,
            Draw(DrawPipeline::Glyph(_))
            | Draw(DrawPipeline::PrivateGlyph(_))
            | Draw(DrawPipeline::MaterialGlyph(..)) => debug_labels::MARKER_DRAW_GLYPHS,
            Draw(DrawPipeline::Sprite(_))
            | Draw(DrawPipeline::BgImage(_))
            | Draw(DrawPipeline::External(_)) => debug_labels::MARKER_DRAW_SPRITES,
            Draw(DrawPipeline::Custom(_) | DrawPipeline::BackdropCustom(..)) => {
                debug_labels::MARKER_DRAW_MATERIAL
            }
            PreparedOp::RenderSlot(_) => debug_labels::MARKER_DRAW_SLOT,
            PreparedOp::Layer(_) => debug_labels::MARKER_LAYER_COMPOSITE,
            PreparedOp::Backdrop(_) => debug_labels::MARKER_BACKDROP_COMPOSITE,
        };
        if self.marker != Some(label) {
            self.pass.insert_debug_marker(label);
            self.marker = Some(label);
        }
    }

    fn set_pipeline(&mut self, pipeline: &'a wgpu::RenderPipeline) {
        if self.pipeline != Some(pipeline) {
            self.pass.set_pipeline(pipeline);
            self.stats.pipeline_updates += 1;
            self.pipeline = Some(pipeline);
        }
    }

    fn set_bind_group(&mut self, index: u32, binding: &wgpu::BindGroup, offsets: &[u32]) {
        if index == 1 {
            self.texture = None;
        }
        self.pass.set_bind_group(index, binding, offsets);
        if let Some(count) = self.stats.bind_group_updates.get_mut(index as usize) {
            *count += 1;
        }
    }

    fn set_texture(&mut self, group: Cow<'a, wgpu::BindGroup>) {
        if self.texture.as_deref() != Some(group.as_ref()) {
            self.set_bind_group(1, &group, &[]);
            self.texture = Some(group);
        }
    }

    fn set_scissor_rect(&mut self, x: u32, y: u32, width: u32, height: u32) {
        self.pass.set_scissor_rect(x, y, width, height);
        self.stats.scissor_updates += 1;
    }

    fn draw(
        &mut self,
        label: Option<&str>,
        vertices: std::ops::Range<u32>,
        instances: std::ops::Range<u32>,
    ) {
        if let Some(label) = label {
            RenderPassDebugGroup::new(self.pass, label).draw(vertices, instances);
        } else {
            self.pass.draw(vertices, instances);
        }
        self.stats.draw_calls += 1;
    }
}

/// Records one or more surfaces into a caller-owned pass and retains their resources together.
/// Keep one wrapper alive for the whole pass. Rebind engine draw state after dropping it.
#[derive(Debug)]
pub struct UiRenderPass<'pass, 'encoder> {
    pass: &'pass mut wgpu::RenderPass<'encoder>,
    view: PassView,
    blend_constant: wgpu::Color,
    stencil_reference: u32,
    retained: PassResources,
    stats: RecordStats,
    #[cfg(test)]
    completed_fences: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

type ResourcePin = Arc<dyn Any + Send + Sync>;

// The largest tier leaves room for frame resources alongside 1,024 texture owners.
const PIN_CAPACITY_TIERS: [usize; 4] = [16, 128, 512, 1280];
const MAX_POOLED_PIN_BUFFERS_PER_TIER: usize = 16;

#[derive(Debug, Default)]
pub(super) struct PassPinPool(Mutex<[Vec<OverflowPins>; PIN_CAPACITY_TIERS.len()]>);

impl PassPinPool {
    fn acquire(&self, tier: usize) -> OverflowPins {
        let available = self.0.lock().unwrap_or_else(PoisonError::into_inner)[tier..]
            .iter_mut()
            .find_map(Vec::pop);
        available.unwrap_or_else(|| OverflowPins {
            pins: Vec::with_capacity(PIN_CAPACITY_TIERS[tier]),
            identities: FxHashSet::with_capacity_and_hasher(
                PIN_CAPACITY_TIERS[tier],
                Default::default(),
            ),
        })
    }

    fn recycle(&self, mut buffer: OverflowPins) {
        let Some(tier) = PIN_CAPACITY_TIERS
            .iter()
            .position(|&capacity| capacity == buffer.pins.capacity())
        else {
            return;
        };
        // Release caller-owned resources before locking the pool.
        buffer.pins.clear();
        buffer.identities.clear();
        let mut tiers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if tiers[tier].len() < MAX_POOLED_PIN_BUFFERS_PER_TIER {
            tiers[tier].push(buffer);
        }
    }
}

struct OverflowPins {
    pins: Vec<ResourcePin>,
    identities: FxHashSet<usize>,
}

impl fmt::Debug for OverflowPins {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OverflowPins")
            .field("len", &self.pins.len())
            .field("capacity", &self.pins.capacity())
            .finish()
    }
}

impl OverflowPins {
    fn retain(&mut self, resource: ResourcePin, pool: &PassPinPool) {
        // The live pin keeps this address valid. Ignore trait-object metadata as Arc::ptr_eq does.
        let identity = Arc::as_ptr(&resource).cast::<()>().addr();
        if self.pins.len() == self.pins.capacity()
            && let Some(tier) = PIN_CAPACITY_TIERS
                .iter()
                .position(|&capacity| capacity > self.pins.len())
        {
            if self.identities.contains(&identity) {
                return;
            }
            let mut larger = pool.acquire(tier);
            larger.pins.append(&mut self.pins);
            larger.identities.extend(self.identities.drain());
            pool.recycle(std::mem::replace(self, larger));
        }
        if self.identities.insert(identity) {
            self.pins.push(resource);
        }
    }
}

#[derive(Debug, Default)]
struct PassResources {
    inline: [Option<ResourcePin>; 3],
    overflow: Option<(Arc<PassPinPool>, OverflowPins)>,
}

impl PassResources {
    #[cfg(test)]
    fn len(&self) -> usize {
        self.inline.iter().flatten().count()
            + self
                .overflow
                .as_ref()
                .map_or(0, |(_, buffer)| buffer.pins.len())
    }

    fn is_empty(&self) -> bool {
        self.inline[0].is_none()
    }

    fn retain(&mut self, resource: ResourcePin, pool: &Arc<PassPinPool>) {
        // A surface with one uniform range, glyph set, and texture needs no pooled storage.
        for slot in &mut self.inline {
            match slot {
                Some(pin) if Arc::ptr_eq(pin, &resource) => return,
                Some(_) => (),
                None => {
                    *slot = Some(resource);
                    return;
                }
            }
        }
        let (pool, buffer) = self
            .overflow
            .get_or_insert_with(|| (Arc::clone(pool), pool.acquire(0)));
        buffer.retain(resource, pool);
    }
}

impl Drop for PassResources {
    fn drop(&mut self) {
        if let Some((pool, buffer)) = self.overflow.take() {
            pool.recycle(buffer);
        }
    }
}

impl<'pass, 'encoder> UiRenderPass<'pass, 'encoder> {
    /// Wraps the caller's pass using the full attachment size in physical pixels.
    pub fn new(pass: &'pass mut wgpu::RenderPass<'encoder>, size: [u32; 2]) -> Self {
        Self::from_view(pass, PassView::full(size))
    }

    pub(super) fn from_view(pass: &'pass mut wgpu::RenderPass<'encoder>, view: PassView) -> Self {
        Self {
            pass,
            view,
            blend_constant: wgpu::Color::TRANSPARENT,
            stencil_reference: 0,
            retained: PassResources::default(),
            stats: RecordStats::default(),
            #[cfg(test)]
            completed_fences: None,
        }
    }

    /// Cumulative Fret commands recorded through this wrapper across all surfaces.
    pub fn stats(&self) -> RecordStats {
        self.stats
    }

    /// Supplies the scissor already set by the caller. Fret intersects with and restores it.
    /// A backdrop prepass must use the same scissor.
    #[must_use]
    pub fn with_scissor(mut self, scissor: [u32; 4]) -> Self {
        self.view.caller_scissor = scissor;
        self
    }

    /// Supplies the caller's already-set `[x, y, width, height, min_depth, max_depth]`.
    /// Render-slot scissors are computed in this viewport, which is restored after each callback.
    /// Render backdrop blur in a separate full attachment for each sub-viewport.
    #[must_use]
    pub fn with_viewport(mut self, viewport: [f32; 6]) -> Self {
        self.view.viewport = viewport;
        self
    }

    /// Supplies a non-default blend constant already set by the caller for slot recording.
    #[must_use]
    pub fn with_blend_constant(mut self, color: wgpu::Color) -> Self {
        self.blend_constant = color;
        self
    }

    /// Supplies a non-default stencil reference already set by the caller for slot recording.
    #[must_use]
    pub fn with_stencil_reference(mut self, reference: u32) -> Self {
        self.stencil_reference = reference;
        self
    }
}

impl Drop for UiRenderPass<'_, '_> {
    fn drop(&mut self) {
        let retained = std::mem::take(&mut self.retained);
        if !retained.is_empty() {
            #[cfg(test)]
            let completed = self.completed_fences.take();
            self.pass.on_submitted_work_done(move || {
                drop(retained);
                #[cfg(test)]
                if let Some(count) = completed {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            });
        }
    }
}

pub(super) fn validate_backdrop_extent(
    size: [u32; 2],
    prepared_size: [f32; 2],
) -> Result<(), RenderError> {
    if size
        .into_iter()
        .zip(prepared_size)
        .all(|(pixels, expected)| (expected.floor()..=expected.ceil()).contains(&(pixels as f32)))
    {
        Ok(())
    } else {
        Err(RenderError::BackdropExtentMismatch)
    }
}

pub(super) fn screen_projection((width, height): (f32, f32), target: PassTargetKey) -> Matrix {
    let mut projection = ortho_projection(width, height);
    projection[3][2] = target.screen_depth();
    projection
}

impl WgpuUiRenderer {
    /// Records a screen pass inside an optional profiling scope.
    pub fn record_profiled(
        &self,
        state: &UiPassState,
        pass: &mut UiRenderPass<'_, '_>,
        profiler: Option<&mut dyn fret_render::ProfilerSink>,
    ) -> Result<(), RenderError> {
        let _guard = fret_render::ProfileGuard::new(profiler, fret_render::ProfileSpan::Record);
        self.render_screen(state, pass)
    }

    /// Records a screen overlay or offscreen surface using its prepared logical extent.
    /// Render slots are skipped.
    /// Returns [`RenderError::StagingUploadNotSubmitted`] while a staging submission is pending.
    pub fn render_screen(
        &self,
        state: &UiPassState,
        pass: &mut UiRenderPass<'_, '_>,
    ) -> Result<(), RenderError> {
        self.record(state, pass, None, None, None)
    }

    /// Records a screen overlay inside the caller's static debug group.
    /// The renderer's main draw group is nested inside this scope.
    pub fn render_screen_with_debug_group(
        &self,
        state: &UiPassState,
        pass: &mut UiRenderPass<'_, '_>,
        group: &'static str,
    ) -> Result<(), RenderError> {
        self.record(state, pass, None, None, Some(group))
    }

    /// Records this state inside the caller's active pass with a caller-provided projection.
    /// For world panels pass the camera projection times view matrix and the actual viewport's
    /// attachment size, which can differ from the panel's local dimensions.
    /// A prepared state can be drawn with several projections in the same submission.
    /// Render slots are skipped.
    /// Returns [`RenderError::StagingUploadNotSubmitted`] while a staging submission is pending.
    /// Custom hardware scissors require an orthographic 2D viewport.
    pub fn render_with_projection(
        &self,
        state: &UiPassState,
        pass: &mut UiRenderPass<'_, '_>,
        projection: Matrix,
    ) -> Result<(), RenderError> {
        self.record(state, pass, Some(projection), None, None)
    }

    /// Records a screen overlay or offscreen surface, invoking the callback at each visible slot.
    /// The callback sets its own pipeline, bindings, and any draw buffers. Fret restores the
    /// caller's dynamic state and rebinds its own draw state before continuing. Slots do not
    /// participate in isolated layers. To include slots in root backdrop captures, also supply
    /// a callback to [`crate::LayerPrepassConfig::with_slots`].
    pub fn render_screen_with_slots<'encoder>(
        &self,
        state: &UiPassState,
        pass: &mut UiRenderPass<'_, 'encoder>,
        mut callback: impl FnMut(RenderSlotCall, &mut wgpu::RenderPass<'encoder>),
    ) -> Result<(), RenderError> {
        self.record(state, pass, None, Some(&mut callback), None)
    }

    /// Like [`Self::render_screen_with_slots`], using an explicit camera or screen projection.
    /// The world's slot scissor is a conservative attachment bound, not a shaped clip.
    pub fn render_with_projection_and_slots<'encoder>(
        &self,
        state: &UiPassState,
        pass: &mut UiRenderPass<'_, 'encoder>,
        projection: Matrix,
        mut callback: impl FnMut(RenderSlotCall, &mut wgpu::RenderPass<'encoder>),
    ) -> Result<(), RenderError> {
        self.record(state, pass, Some(projection), Some(&mut callback), None)
    }

    pub(super) fn check_recording_state(&self, state: &UiPassState) -> Result<(), RenderError> {
        if !Arc::ptr_eq(&self.id, &state.renderer_id) {
            return Err(RenderError::ForeignPassState);
        }
        if let Some(frame) = &state.prepared {
            if state.pins_released {
                return Err(RenderError::AtlasPinsReleased);
            }
            if state.revisions.textures.values().any(|texture| {
                texture
                    .binding
                    .as_ref()
                    .is_some_and(|slot| slot.is_invalidated())
            }) {
                return Err(RenderError::InvalidatedTextureCandidate);
            }
            if frame.awaiting_staging_submission {
                return Err(RenderError::StagingUploadNotSubmitted);
            }
        }
        Ok(())
    }

    fn record<'encoder>(
        &self,
        state: &UiPassState,
        pass: &mut UiRenderPass<'_, 'encoder>,
        projection: Option<Matrix>,
        callback: Option<&mut RenderSlotCallback<'_, 'encoder>>,
        group: Option<&'static str>,
    ) -> Result<(), RenderError> {
        self.check_recording_state(state)?;
        let view = pass.view;
        let attachment_size = view.attachment_size;
        let Some(frame) = &state.prepared else {
            return Ok(());
        };
        let screen = screen_projection(frame.signature.logical_size, frame.signature.target);
        let projection = match projection {
            Some(matrix) => matrix,
            None if frame.signature.world_space => return Err(RenderError::ProjectionRequired),
            None => screen,
        };
        if frame.signature.sandbox.is_some()
            && (attachment_size != frame.pixel_extent
                || !view.full_viewport()
                || (!frame.signature.world_space
                    && screen_plane(projection) != screen_plane(screen)))
        {
            return Err(RenderError::SandboxProjection);
        }
        view.validate(state.backdrop.is_some())?;
        if state.resources.is_empty() {
            return Ok(());
        }
        if let Some(backdrop) = &state.backdrop {
            if screen_plane(projection) != screen_plane(screen) {
                return Err(RenderError::UnsupportedBackdropProjection);
            }
            backdrop.check_prepared_for(attachment_size, view.caller_scissor)?;
            validate_backdrop_extent(attachment_size, frame.viewport_size)?;
        }
        if state.layer_count() != 0 && state.layers.as_ref().is_none_or(|layers| !layers.ready) {
            return Err(RenderError::LayersNotPrepared);
        }
        self.validate_attachment_size(attachment_size)?;
        let target = RecordTarget::root(state, frame, attachment_size, projection);
        self.record_batches_with_slots(
            state,
            pass,
            (target, group),
            0..state.resources.len(),
            callback,
        )
    }

    pub(super) fn stage_default_views(
        &self,
        state: &UiPassState,
        upload: &mut impl FnMut(&wgpu::Buffer, u64, &[u8]) -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        let Some(frame) = &state.prepared else {
            return Ok(());
        };
        let mut uniforms = state
            .uniforms
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        uniforms.begin_views();
        let result = (|| {
            let mut stage = |target, viewport| {
                uniforms.stage_view(
                    &self.device,
                    (&self.frame_layout, &state.frame_buffers),
                    self.globals(state, frame, target, viewport),
                    &mut *upload,
                )
            };
            if !frame.signature.world_space && !state.resources.is_empty() {
                let viewport = PassView::full(frame.pixel_extent).viewport;
                let projection =
                    screen_projection(frame.signature.logical_size, frame.signature.target);
                let mut target = RecordTarget::root(state, frame, frame.pixel_extent, projection);
                stage(target, viewport)?;
                if state
                    .backdrop
                    .as_ref()
                    .is_some_and(|backdrop| backdrop.reads_root())
                {
                    target.key = target.key.backdrop_prefix();
                    stage(target, viewport)?;
                }
            }
            if let Some(key) = frame.signature.layer_target {
                for layer in &state.geometry.layers.draws {
                    if let Some(pixels) = layer.pixels {
                        stage(
                            RecordTarget::layer(key, pixels, frame.signature.scale),
                            PassView::full(pixels.size).viewport,
                        )?;
                    }
                }
            }
            Ok(())
        })();
        uniforms.finish_views();
        if result.is_err() {
            uniforms.discard_pending_views();
        }
        result
    }

    pub(super) fn stage_root_view(
        &self,
        state: &UiPassState,
        size: [u32; 2],
        viewport: [f32; 6],
        projection: Option<Matrix>,
        upload: &mut impl FnMut(&wgpu::Buffer, u64, &[u8]) -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        let Some(frame) = &state.prepared else {
            return Ok(());
        };
        self.validate_attachment_size(size)?;
        PassView {
            viewport,
            ..PassView::full(size)
        }
        .validate(false)?;
        let projection = match projection {
            Some(matrix) => matrix,
            None if frame.signature.world_space => return Err(RenderError::ProjectionRequired),
            None => screen_projection(frame.signature.logical_size, frame.signature.target),
        };
        let target = RecordTarget::root(state, frame, size, projection);
        state
            .uniforms
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stage_extra_view(
                &self.device,
                (&self.frame_layout, &state.frame_buffers),
                self.globals(state, frame, target, viewport),
                upload,
            )
    }

    pub(super) fn globals(
        &self,
        state: &UiPassState,
        frame: &PreparedPass,
        target: RecordTarget,
        viewport: [f32; 6],
    ) -> Globals {
        let gamma = frame.style.gamma.unwrap_or(self.gamma);
        // Isolated attachments are linear, but their glyph coverage must match the root blend.
        let root_blends_in_srgb = state.target_encoding == ColorTransfer::Srgb
            && !frame.signature.target.color_format().has_srgb_suffix();
        let [x, y, width, height, ..] = viewport;
        let exact_glyph_grid = !frame.signature.world_space
            && (target.is_layer
                || (target.view_proj
                    == screen_plane(screen_projection(
                        frame.signature.logical_size,
                        frame.signature.target,
                    ))
                    && [x, y].into_iter().all(|origin| origin.fract() == 0.0)
                    && [width, height]
                        .into_iter()
                        .zip(frame.viewport_size)
                        .all(|(actual, expected)| (actual - expected).abs() < 0.001)));
        Globals {
            view_proj: target.view_proj,
            local_transform: IDENTITY,
            viewport_size: frame.viewport_size,
            attachment_size: [viewport[2], viewport[3]],
            scale_factor: frame.signature.scale,
            hdr_white_scale: target.white_scale(),
            flags: Globals::encode_flags(
                target.encoding() == 2,
                frame.style.transfer.unwrap_or(state.glyph_display_transfer) == ColorTransfer::Srgb
                    && !root_blends_in_srgb,
                frame.signature.world_space && !target.is_layer,
                gamma.is_tuned(),
                exact_glyph_grid,
            ) | Globals::dither_flags(target.key.color_format())
                | Globals::headroom_flags(target.headroom())
                | (u32::from(target.is_layer) * Globals::ISOLATED_ATTACHMENT),
            primitive_aux_start: state.geometry.instances.extra_start(),
            gamma_ratios: gamma.gamma_ratios,
            glyph_contrast: gamma.contrast,
            time_seconds: frame.style.time_seconds,
            layer_origin_px: if target.is_layer {
                target.pixels.origin.map(|value| value as f32)
            } else {
                [0.0, 0.0]
            },
            crisp_edges: u32::from(frame.style.crisp_edges),
            reserved_tail: [0; 3],
        }
    }

    pub(super) fn record_batches_with_slots<'encoder>(
        &self,
        state: &UiPassState,
        recording: &mut UiRenderPass<'_, 'encoder>,
        (target, group): (RecordTarget, Option<&'static str>),
        batches: std::ops::Range<usize>,
        mut callback: Option<&mut RenderSlotCallback<'_, 'encoder>>,
    ) -> Result<(), RenderError> {
        if batches.is_empty() {
            return Ok(());
        }
        let view = recording.view;
        let viewport = view.viewport;
        let frame = state
            .prepared
            .as_ref()
            .ok_or(RenderError::LayersNotPrepared)?;
        let mut index = batches.start;
        let visible = std::iter::from_fn(move || {
            while index < batches.end {
                let batch_index = index;
                index = self.next_batch(state, index);
                let batch = &state.geometry.batcher.batches[batch_index];
                let resources = &state.resources[batch_index];
                if matches!(resources, BatchResources::Inactive) {
                    continue;
                }
                let BatchKey { op, scissor, .. } = batch.key;
                let scissor = if let Some(scissor) = scissor {
                    let mapped = match scissor {
                        HardwareScissor::Pixels(rect) => target
                            .pixels
                            .scissor(rect)
                            .and_then(|rect| view.intersect(rect)),
                        HardwareScissor::Logical(bits) => {
                            let clip = HardwareScissor::to_bounds(bits);
                            if target.is_layer {
                                view.logical_rect_to_scissor(
                                    clip,
                                    frame.signature.scale,
                                    target.pixels.origin,
                                )
                            } else {
                                project_material_scissor(clip, target.view_proj, view)
                            }
                        }
                    };
                    let Some(rect) = mapped else {
                        continue;
                    };
                    rect
                } else {
                    view.caller_scissor
                };
                if let PreparedOp::Layer(id) = op
                    && state.geometry.layers.draws[id as usize].pixels.is_none()
                {
                    continue;
                }
                return Some((batch_index, batch, resources, scissor));
            }
            None
        });
        // Look past leading host slots before changing caller state or invoking callbacks.
        // Fully culled and slot-only passes need no frame uniforms.
        let uniforms = if visible
            .clone()
            .any(|(_, batch, _, _)| !matches!(batch.key.op, PreparedOp::RenderSlot(_)))
        {
            let globals = self.globals(state, frame, target, viewport);
            let mut storage = state
                .uniforms
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let range = if let Some(queue) = &frame.queue {
                storage.acquire(
                    (&self.device, queue),
                    (&self.frame_layout, &state.frame_buffers),
                    globals,
                )?
            } else {
                storage.ready_view(globals)?
            };
            recording
                .retained
                .retain(range.pin.clone(), &self.pass_pin_pool);
            Some(range)
        } else {
            None
        };
        if !target.is_layer
            && !target.backdrop_prefix
            && (state.backdrop.is_some() || view != PassView::full(view.attachment_size))
        {
            // Apply the validated region so the composite uses the capture's coordinates.
            view.apply(recording.pass);
            recording.stats.scissor_updates += 1;
        }
        let mut caller_group;
        let raw = if let Some(label) = group {
            caller_group = RenderPassDebugGroup::new(recording.pass, label);
            &mut *caller_group
        } else {
            &mut *recording.pass
        };
        let mut main_group;
        let raw = if !target.is_layer && !target.backdrop_prefix {
            main_group = RenderPassDebugGroup::new(raw, debug_labels::GROUP_WGPU_MAIN_PASS);
            &mut *main_group
        } else {
            raw
        };
        let mut pass = DrawCommands {
            pass: raw,
            stats: &mut recording.stats,
            pipeline: None,
            texture: None,
            marker: None,
        };
        let retained = &mut recording.retained;
        let mut active_transform = None;
        let mut active_pipeline = None;
        let mut active_scissor = view.caller_scissor;
        let pipelines = self.pipelines.get(&target.key);
        let used = if target.key == frame.signature.target {
            frame.root_pipelines
        } else if Some(target.key) == frame.signature.layer_target {
            frame.layer_pipelines
        } else {
            frame.prefix_pipelines
        };
        for (batch_index, batch, resources, scissor) in visible {
            let label = state
                .geometry
                .labels
                .as_ref()
                .and_then(|labels| match batch.key.op {
                    PreparedOp::Layer(id) => labels.layers.label(id),
                    PreparedOp::Backdrop(id) => labels.backdrops.label(id),
                    Draw(DrawPipeline::Custom(_) | DrawPipeline::BackdropCustom(..))
                    | Draw(DrawPipeline::External(_))
                    | PreparedOp::RenderSlot(_) => {
                        // A merged draw is represented by its first labelled instance.
                        state.geometry.batcher.permutation[batch.start as usize..batch.end as usize]
                            .iter()
                            .find_map(|&item| labels.items.label(item))
                    }
                    Draw(_) => None,
                });
            let BatchKey {
                op,
                transform,
                vertex_count,
                ..
            } = batch.key;
            let mut layer_blend = None;
            let simple_image =
                matches!(resources, BatchResources::SimpleImage) && target.headroom().is_none();
            match op {
                PreparedOp::RenderSlot(id) => {
                    let Some(callback) = callback.as_deref_mut() else {
                        continue;
                    };
                    let entry = state.geometry.render_slots[id as usize];
                    let transform = state.geometry.transforms[batch.key.transform];
                    let Some(scissor) = entry.scissor(view, target.view_proj, transform) else {
                        continue;
                    };
                    pass.mark_batch(batch.key.op);
                    if active_scissor != scissor {
                        let [x, y, width, height] = scissor;
                        pass.set_scissor_rect(x, y, width, height);
                    }
                    {
                        let mut group;
                        let slot_pass = if let Some(label) = label {
                            group = RenderPassDebugGroup::new(pass.pass, label);
                            &mut *group
                        } else {
                            &mut *pass.pass
                        };
                        callback(
                            RenderSlotCall::new(
                                entry.id,
                                entry.bounds,
                                scissor,
                                target.key,
                                target.backdrop_prefix,
                            ),
                            slot_pass,
                        );
                    }
                    view.apply(pass.pass);
                    pass.stats.scissor_updates += 1;
                    pass.pass.set_blend_constant(recording.blend_constant);
                    pass.pass.set_stencil_reference(recording.stencil_reference);
                    pass.pipeline = None;
                    pass.texture = None;
                    active_transform = None;
                    active_pipeline = None;
                    active_scissor = view.caller_scissor;
                    continue;
                }
                Draw(pipeline) => {
                    let pipeline = match pipeline {
                        DrawPipeline::Quad if used.has(super::UsedPipelines::INDEXED_GRADIENT) => {
                            DrawPipeline::GradientQuad
                        }
                        other => other,
                    };
                    if active_pipeline != Some((pipeline, simple_image)) {
                        pass.mark_batch(op);
                        let pipelines = pipelines.expect("pipelines for a drawable batch");
                        let mut indexed = None;
                        let mut bind_texture = |id| -> Result<bool, RenderError> {
                            let binding = state.revisions.textures[&fret_render::TextureId(id)]
                                .binding
                                .as_ref()
                                .expect("prepared texture binding")
                                .current_binding()?;
                            if let Some(owner) = binding.owner {
                                retained.retain(owner, &self.pass_pin_pool);
                            }
                            pass.set_texture(Cow::Owned(binding.group));
                            Ok(binding.simple_sampling)
                        };
                        match pipeline {
                            DrawPipeline::SimpleQuad => {
                                pass.set_pipeline(pipelines.simple_quad(used))
                            }
                            DrawPipeline::Quad => pass.set_pipeline(pipelines.quad(used)),
                            DrawPipeline::GradientQuad => {
                                indexed = Some(IndexedPaint::Gradient);
                                pass.set_pipeline(pipelines.paint(IndexedPaint::Gradient));
                            }
                            DrawPipeline::Sprite(id) | DrawPipeline::External(id) => {
                                let simple_sampling = bind_texture(id)?;
                                pass.set_pipeline(pipelines.image(
                                    self,
                                    target.key,
                                    simple_image && simple_sampling,
                                    matches!(pipeline, DrawPipeline::Sprite(_)),
                                )?);
                            }
                            DrawPipeline::BgImage(id) => {
                                bind_texture(id)?;
                                indexed = Some(IndexedPaint::BgImage);
                                pass.set_pipeline(pipelines.paint(IndexedPaint::BgImage));
                            }
                            DrawPipeline::Glyph(_)
                            | DrawPipeline::PrivateGlyph(_)
                            | DrawPipeline::MaterialGlyph(..) => {
                                let BatchResources::Glyph {
                                    binding,
                                    distance,
                                    material,
                                } = resources
                                else {
                                    return Err(RenderError::GlyphAtlasFull);
                                };
                                retained.retain(state.glyph_pins.clone(), &self.pass_pin_pool);
                                let pipeline = if let Some(material) = material {
                                    let material = if !target.is_layer
                                        && target.key != frame.signature.target
                                    {
                                        &state
                                            .backdrop
                                            .as_ref()
                                            .expect("backdrop prefix")
                                            .prefix_materials[&batch_index]
                                    } else {
                                        material
                                    };
                                    let groups = material
                                        .extra_groups
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner);
                                    for (i, group) in groups.iter().enumerate() {
                                        if let Some(group) = group {
                                            pass.set_bind_group(i as u32 + 2, group, &[]);
                                        }
                                    }
                                    if *distance {
                                        material
                                            .distance_pipeline
                                            .as_ref()
                                            .expect("glyph distance pipeline")
                                    } else {
                                        &material.pipeline
                                    }
                                } else if *distance {
                                    pipelines.distance_glyph()
                                } else {
                                    pipelines.glyph(used)
                                };
                                pass.set_pipeline(pipeline);
                                pass.set_texture(Cow::Borrowed(binding));
                            }
                            DrawPipeline::Custom(id) | DrawPipeline::BackdropCustom(id, _) => {
                                if target.coverage_only {
                                    let pipelines = self
                                        .backdrop_pipelines
                                        .as_ref()
                                        .expect("backdrop pipelines")
                                        .for_layer(frame.signature.layer_target);
                                    pass.set_pipeline(pipelines.material_coverage());
                                } else {
                                    let BatchResources::Custom(material) = resources else {
                                        return Err(RenderError::MissingMaterial(
                                            fret_render::MaterialId(id),
                                        ));
                                    };
                                    let material = if !target.is_layer
                                        && target.key != frame.signature.target
                                    {
                                        let backdrop =
                                            state.backdrop.as_ref().expect("backdrop prefix");
                                        &backdrop.prefix_materials[&batch_index]
                                    } else {
                                        material
                                    };
                                    pass.set_pipeline(&material.pipeline);
                                    if let DrawPipeline::BackdropCustom(_, backdrop_id) = pipeline {
                                        let backdrop =
                                            state.backdrop.as_ref().expect("backdrop state");
                                        let binding =
                                            backdrop.material_binding(backdrop_id as usize);
                                        retained.retain(binding.pin.clone(), &self.pass_pin_pool);
                                        pass.set_bind_group(1, &binding.group, &[]);
                                    }
                                    let first_user_group = material.first_user_group();
                                    let groups = material
                                        .extra_groups
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner);
                                    for (index, group) in groups.iter().enumerate() {
                                        if let Some(group) = group {
                                            pass.set_bind_group(
                                                index as u32 + first_user_group,
                                                group,
                                                &[],
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(indexed) = indexed {
                            let buffers = state
                                .paint_buffers
                                .as_ref()
                                .expect("prepared indexed paint");
                            pass.set_bind_group(indexed.group(), buffers.binding(indexed), &[]);
                        }
                        active_pipeline = Some((pipeline, simple_image));
                    }
                }
                PreparedOp::Backdrop(index) => {
                    pass.mark_batch(op);
                    active_pipeline = None;
                    let pipelines = self
                        .backdrop_pipelines
                        .as_ref()
                        .expect("backdrop pipelines")
                        .for_layer(frame.signature.layer_target);
                    if target.coverage_only {
                        pass.set_pipeline(pipelines.coverage());
                    } else {
                        let blend = pipelines.composite(target.key);
                        pass.set_pipeline(&blend.first);
                        layer_blend = Some(blend);
                        let backdrop = state.backdrop.as_ref().expect("backdrop state");
                        let binding = backdrop.binding(index as usize);
                        retained.retain(binding.pin.clone(), &self.pass_pin_pool);
                        pass.set_bind_group(1, &binding.group, &[]);
                    }
                }
                PreparedOp::Layer(id) => {
                    let id = id as usize;
                    let layer = &state.geometry.layers.draws[id];
                    let filtered = layer.is_filtered();
                    if !target.coverage_only && layer.composites_scene() {
                        layer_blend = Some(
                            self.backdrop_pipelines
                                .as_ref()
                                .expect("backdrop pipelines")
                                .for_layer(frame.signature.layer_target)
                                .scene_layer(target.key, filtered),
                        );
                    } else if target.scene_underlay
                        && !target.coverage_only
                        && (layer.blend_mode.is_destination_mask()
                            || layer.blend_mode == BlendMode::SrcIn)
                    {
                        layer_blend = Some(
                            self.backdrop_pipelines
                                .as_ref()
                                .expect("backdrop pipelines")
                                .for_layer(frame.signature.layer_target)
                                .scene_mask(layer.blend_mode, filtered),
                        );
                    } else {
                        let mode = if target.coverage_only {
                            match layer.blend_mode {
                                BlendMode::SrcIn => BlendMode::DstIn,
                                mode if mode.is_destination_mask() => mode,
                                _ => BlendMode::SrcOver,
                            }
                        } else {
                            layer.blend_mode
                        };
                        let filtered =
                            filtered && !(target.coverage_only && layer.composites_scene());
                        if mode != BlendMode::SrcOver || filtered {
                            layer_blend =
                                Some(&self.layer_pipelines[&(target.key, mode, filtered)]);
                        }
                    }
                    pass.mark_batch(op);
                    active_pipeline = None;
                    let pipelines = pipelines.expect("layer composite pipelines");
                    let draw = &state.geometry.layers.draws[id];
                    let layer = state.layers.as_ref().expect("layer state").textures[id]
                        .as_ref()
                        .expect("prepared layer texture");
                    if target.coverage_only && draw.composites_scene() && draw.is_filtered() {
                        let coverage_pipeline = self
                            .backdrop_pipelines
                            .as_ref()
                            .and_then(|pipelines| {
                                pipelines
                                    .for_layer(frame.signature.layer_target)
                                    .filtered_scene_coverage
                                    .as_ref()
                            })
                            .expect("filtered scene coverage pipeline");
                        pass.set_pipeline(coverage_pipeline);
                        pass.set_bind_group(1, &layer.binding, &[]);
                    } else {
                        pass.set_pipeline(match layer_blend {
                            Some(blend) => &blend.first,
                            None => pipelines.image(self, target.key, simple_image, false)?,
                        });
                        let binding = if target.coverage_only {
                            if draw.composites_scene() {
                                &layer.coverage.as_ref().expect("scene coverage").binding
                            } else {
                                layer.coverage_source.as_ref().unwrap_or(&layer.binding)
                            }
                        } else if target.scene_underlay
                            && (draw.blend_mode.is_destination_mask()
                                || draw.blend_mode == BlendMode::SrcIn)
                        {
                            layer
                                .scene_mask_binding
                                .as_ref()
                                .expect("scene-backed mask binding")
                        } else {
                            &layer.binding
                        };
                        pass.set_bind_group(1, binding, &[]);
                    }
                }
            }
            if active_scissor != scissor {
                let [x, y, w, h] = scissor;
                pass.set_scissor_rect(x, y, w, h);
                active_scissor = scissor;
            }
            if active_transform != Some(transform) {
                let uniform = uniforms.as_ref().expect("frame uniform range");
                pass.set_bind_group(0, &uniform.binding, &[uniform.offset(transform)]);
                active_transform = Some(transform);
            }
            let draw_vertices = if target.coverage_only
                && matches!(
                    op,
                    Draw(DrawPipeline::Custom(_) | DrawPipeline::BackdropCustom(..))
                ) {
                4
            } else {
                vertex_count
            };
            pass.draw(
                label,
                0..draw_vertices,
                state
                    .geometry
                    .instances
                    .range(batch_index, batch.end - batch.start),
            );
            if let Some(second) = layer_blend.and_then(|blend| blend.second.as_ref()) {
                pass.set_pipeline(second);
                active_pipeline = None;
                pass.draw(
                    label,
                    0..vertex_count,
                    state
                        .geometry
                        .instances
                        .range(batch_index, batch.end - batch.start),
                );
            }
        }
        if active_scissor != view.caller_scissor {
            let [x, y, w, h] = view.caller_scissor;
            pass.set_scissor_rect(x, y, w, h);
        }
        Ok(())
    }
}

#[test]
fn slot_and_material_clips_share_fractional_viewport_edges() {
    let view = PassView::new(
        [128; 2],
        [10.5, 20.75, 64.0, 64.0, 0.0, 1.0],
        [12, 21, 100, 50],
    );
    view.validate(false).unwrap();
    let projection = ortho_projection(64.0, 64.0);
    for (bounds, expected) in [
        (
            Rect::new(-50.0, -50.0, 200.0, 200.0),
            Some([12, 21, 62, 50]),
        ),
        (Rect::new(8.0, 12.0, 24.0, 20.0), Some([18, 33, 24, 20])),
        (Rect::new(-80.0, -80.0, 10.0, 10.0), None),
        (Rect::new(70.0, 1.0, 10.0, 10.0), None),
    ] {
        let visible = Bounds::from_rect(bounds);
        let slot = RenderSlotEntry {
            id: 1,
            bounds,
            visible,
            clip_rect: visible,
        };
        assert_eq!(slot.scissor(view, projection, IDENTITY), expected);
        assert_eq!(
            project_material_scissor(visible, projection, view),
            expected
        );
        assert_eq!(view.logical_rect_to_scissor(visible, 1.0, [0; 2]), expected);
    }
}

#[cfg(test)]
#[test]
fn backdrop_viewport_requires_full_attachment_and_bounded_scissor() {
    let size = [100, 80];
    let full = PassView::full(size).viewport;
    let validate_backdrop_viewport =
        |size, viewport, scissor| PassView::new(size, viewport, scissor).validate(true);
    assert!(validate_backdrop_viewport(size, full, [9, 8, 91, 72]).is_ok());
    assert!(matches!(
        validate_backdrop_viewport(
            size,
            [4.0, 6.0, 96.0, 74.0, 0.0, 1.0],
            PassView::full(size).caller_scissor
        ),
        Err(RenderError::UnsupportedBackdropViewport)
    ));
    assert!(matches!(
        validate_backdrop_viewport(size, full, [u32::MAX, 0, 1, 1]),
        Err(RenderError::InvalidBackdropScissor)
    ));
    assert!(validate_backdrop_extent(size, [99.99999, 80.00001]).is_ok());
    assert!(matches!(
        validate_backdrop_extent(size, [80.0, 80.0]),
        Err(RenderError::BackdropExtentMismatch)
    ));
}

#[cfg(test)]
#[test]
fn w2a_slot_scissor_uses_transformed_bounds_and_restores_caller_extent() {
    let bounds = Rect::new(4.0, 2.0, 32.0, 40.0);
    let visible = Bounds::from_rect(Rect::new(12.0, 12.0, 24.0, 20.0));
    let entry = RenderSlotEntry {
        id: 7,
        bounds,
        visible,
        clip_rect: visible,
    };
    let transform = fret_render::Affine2d::translation([8.0, 10.0]).matrix();
    let viewport = [10.0, 20.0, 128.0, 128.0, 0.0, 1.0];
    let caller = [40, 36, 40, 70];
    assert_eq!(
        entry.scissor(
            PassView::new([160; 2], viewport, caller),
            ortho_projection(64.0, 64.0),
            transform
        ),
        Some([40, 44, 40, 40])
    );
    assert_eq!(
        entry.scissor(
            PassView::new([160; 2], viewport, [0, 0, 12, 12]),
            ortho_projection(64.0, 64.0),
            transform
        ),
        None
    );
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use fret_render::{
        AlphaMode, Color, ColorTransfer, DrawList, Icon, IconPath, IconStyle, Rect, TextureId,
        UiSurface, UvRect,
    };

    use super::*;
    use crate::{ExternalTextureDesc, TextureSamplerDesc};

    #[test]
    fn missing_ring_view_leaves_slots_stats_and_pins_untouched() {
        use crate::test_support::{OffscreenTarget, record_offscreen};
        use crate::{FrameRingUpload, StagingRing};

        let (adapter, device, queue) = super::super::noop_device();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut state = renderer.create_pass_state();
        let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
        let surface = UiSurface::Offscreen {
            width: 64.0,
            height: 64.0,
            scale_factor: 1.0,
        };
        let mut list = DrawList::new();
        let bounds = Rect::new(0.0, 0.0, 32.0, 32.0);
        list.push(fret_render::DrawCmd::RenderSlot { id: 1, bounds });
        list.push_quad(
            bounds,
            Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        let mut ring = StagingRing::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        ring.begin_frame().unwrap();
        let token = renderer
            .prepare_with_ring(
                &mut state,
                &list,
                target,
                surface,
                &fret_render::font_resolver(|_| None),
                FrameRingUpload::new(&mut encoder, &mut ring),
            )
            .unwrap();
        ring.finish(&mut encoder).unwrap();
        token.submitted(&crate::SubmissionReceipt::from_submit(
            queue.submit([encoder.finish()]),
        ));

        let mut encoder = device.create_command_encoder(&Default::default());
        record_offscreen(
            &device,
            &mut encoder,
            OffscreenTarget::new([64; 2], target),
            |pass| {
                let mut ui = UiRenderPass::new(pass, [64; 2])
                    .with_viewport([0.0, 0.0, 48.0, 48.0, 0.0, 1.0]);
                let result = renderer
                    .render_screen_with_slots(&state, &mut ui, |_, _| panic!("unstaged slot"));
                assert!(matches!(result, Err(RenderError::RingUploadRequired)));
                assert_eq!(ui.stats(), RecordStats::default());
                assert!(ui.retained.is_empty());
                Ok::<_, RenderError>(())
            },
        )
        .unwrap();
    }

    #[test]
    fn recorded_passes_recycle_pins_after_they_are_released() {
        // Allow for uniform and glyph pins alongside 1,024 distinct texture owners.
        let pins: Vec<_> = (0..1026).map(|_| Arc::new(())).collect();
        let pool = Arc::new(PassPinPool::default());
        let record = |count: usize| {
            let mut retained = PassResources::default();
            assert!(retained.is_empty());
            let pins = &pins[..count];
            for pin in pins.iter().chain(pins.iter().rev()) {
                retained.retain(pin.clone(), &pool);
            }
            assert_eq!(retained.len(), count);
            retained
        };
        let frame = |first: usize, second: usize| {
            let a = record(first);
            let b = record(second);
            let shared = first.min(second);
            let largest = first.max(second);
            assert!(pins[..shared].iter().all(|pin| Arc::strong_count(pin) == 3));
            assert!(
                pins[shared..largest]
                    .iter()
                    .all(|pin| Arc::strong_count(pin) == 2)
            );
            drop(a);
            assert!(pins[..second].iter().all(|pin| Arc::strong_count(pin) == 2));
            assert!(pins[second..].iter().all(|pin| Arc::strong_count(pin) == 1));
            drop(b);
            assert!(pins.iter().all(|pin| Arc::strong_count(pin) == 1));
        };
        let inline = allocation_counter::measure(|| drop(record(3)));
        assert_eq!(inline.count_total, 0, "{inline:?}");
        let sizes = [(128, pins.len()), (pins.len(), 128), (256, 512)];
        for (first, second) in sizes {
            frame(first, second);
        }
        let allocations = allocation_counter::measure(|| {
            for _ in 0..32 {
                for (first, second) in sizes {
                    frame(first, second);
                }
            }
        });
        assert_eq!(allocations.count_total, 0, "{allocations:?}");
    }

    #[test]
    fn pass_pin_pool_caps_each_tier_and_drops_oversized_buffers() {
        let pool = Arc::new(PassPinPool::default());
        let mut oversized = PassResources::default();
        let count = PIN_CAPACITY_TIERS.last().unwrap() + 8;
        for _ in 0..count {
            oversized.retain(Arc::new(()), &pool);
        }
        assert_eq!(oversized.len(), count);
        drop(oversized);
        assert!(pool.0.lock().unwrap().last().unwrap().is_empty());

        for (tier, capacity) in PIN_CAPACITY_TIERS.into_iter().enumerate() {
            let tier_pool = PassPinPool::default();
            let burst: Vec<_> = (0..(MAX_POOLED_PIN_BUFFERS_PER_TIER + 1))
                .map(|_| tier_pool.acquire(tier))
                .collect();
            for buffer in burst {
                tier_pool.recycle(buffer);
            }
            let tiers = tier_pool.0.lock().unwrap();
            let buffers = &tiers[tier];
            assert_eq!(buffers.len(), MAX_POOLED_PIN_BUFFERS_PER_TIER);
            for buffer in buffers {
                assert_eq!(buffer.pins.capacity(), capacity);
                assert!(buffer.pins.is_empty());
                assert!(buffer.identities.is_empty());
            }
        }
    }

    #[test]
    fn one_completion_fence_releases_all_draws_in_the_native_pass() {
        let instance = wgpu::Instance::default();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            eprintln!("Skipping fret-wgpu record test: no GPU adapter");
            return;
        };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut state = renderer.create_pass_state();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let texture = |usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 64,
                    height: 64,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let input = texture(wgpu::TextureUsages::TEXTURE_BINDING);
        let output =
            texture(wgpu::TextureUsages::RENDER_ATTACHMENT).create_view(&Default::default());
        let ids = [1, 2, 3, 4].map(TextureId);
        let leases = ids.map(|id| {
            let owner = Arc::new(());
            let lease = Arc::downgrade(&owner);
            renderer
                .register_external_texture(
                    id,
                    ExternalTextureDesc::from_texture(
                        input.clone(),
                        ColorTransfer::Linear,
                        AlphaMode::Straight,
                        TextureSamplerDesc::LINEAR,
                    )
                    .with_owner(owner),
                )
                .unwrap();
            lease
        });
        let bounds = Rect::new(4.0, 4.0, 32.0, 32.0);
        let mut list = DrawList::new();
        for id in ids {
            list.push_external_texture(bounds, id, UvRect::FULL, Color::WHITE, Default::default());
        }
        list.push_icon(
            &Icon::new([IconPath::new("M2 2H22V22H2Z", IconStyle::Fill)]),
            bounds,
            Color::WHITE,
        );
        renderer
            .prepare(
                &mut state,
                &queue,
                &list,
                PassTargetKey::new(format),
                UiSurface::Offscreen {
                    width: 64.0,
                    height: 64.0,
                    scale_factor: 1.0,
                },
            )
            .unwrap();
        let completed = Arc::new(AtomicUsize::new(0));
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &output,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            let mut ui = UiRenderPass::new(&mut pass, [64; 2]);
            ui.completed_fences = Some(completed.clone());
            renderer.render_screen(&state, &mut ui).unwrap();
            let mut projection = ortho_projection(64.0, 64.0);
            projection[3][0] += 0.2;
            renderer
                .render_with_projection(&state, &mut ui, projection)
                .unwrap();
            assert_eq!(ui.retained.len(), 7);
            let RecordStats {
                draw_calls,
                bind_group_updates,
                pipeline_updates,
                scissor_updates,
            } = ui.stats();
            assert_eq!(draw_calls, 10);
            assert_eq!(bind_group_updates, [2, 10, 0, 0, 0, 0, 0, 0]);
            assert_eq!(pipeline_updates, 4);
            assert_eq!(scissor_updates, 0);
        }
        for id in ids {
            assert!(renderer.unregister_external_texture(id));
        }
        drop(state);
        assert!(leases.iter().all(|lease| lease.strong_count() == 1));
        assert_eq!(completed.load(Ordering::Relaxed), 0);
        let submit = queue.submit([encoder.finish()]);
        device
            .poll(wgpu::PollType::Wait {
                submission_index: submit,
                timeout: None,
            })
            .unwrap();
        assert_eq!(completed.load(Ordering::Relaxed), 1);
        assert!(leases.iter().all(|lease| lease.strong_count() == 0));
    }
}
