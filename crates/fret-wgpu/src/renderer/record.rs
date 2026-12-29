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
use super::snap::{material_scissor, project_material_scissor, screen_plane};
use super::uniforms::Globals;
use super::{
    BatchKey, BatchResources, Bounds, HardwareScissor, IDENTITY, Matrix, PassTargetKey, Pipeline,
    PreparedPass, RenderError, UiPassState, WgpuUiRenderer, mul, ortho_projection,
};
use crate::debug_labels::{self, RenderPassDebugGroup};

/// Geometry and effective scissor for a caller draw at a render-slot command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderSlotCall {
    /// Caller-assigned ID carried by the render slot command.
    pub id: u32,
    /// The slot bounds in local draw-list coordinates.
    pub bounds: Rect,
    /// Physical `[x, y, width, height]` already set on the pass. For shaped clips this is coarse.
    pub scissor_px: [u32; 4],
    /// Attachment state the slot's pipeline must match, including during backdrop replay.
    pub target: PassTargetKey,
    /// Whether this invocation is sampling the slot for the backdrop rather than presenting it.
    pub backdrop_prefix: bool,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct RenderSlotEntry {
    pub(super) id: u32,
    pub(super) bounds: Rect,
    pub(super) visible: Bounds,
    pub(super) clip_rect: Bounds,
}

impl RenderSlotEntry {
    fn scissor(
        self,
        viewport: [f32; 6],
        caller: [u32; 4],
        view_proj: Matrix,
        transform: Matrix,
    ) -> Option<[u32; 4]> {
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
        let [x, y, width, height, ..] = viewport.map(f64::from);
        let [left, top, right, bottom] = Bounds::from_rect(projected).as_array().map(f64::from);
        let edge = |value: f64| (value - 0.5).ceil() as u32;
        let left = edge(x + (1.0 + left) * width * 0.5);
        let right = edge(x + (1.0 + right) * width * 0.5);
        let top_px = edge(y + (1.0 - bottom) * height * 0.5);
        let bottom_px = edge(y + (1.0 - top) * height * 0.5);
        intersect_scissor(
            [
                left,
                top_px,
                right.saturating_sub(left),
                bottom_px.saturating_sub(top_px),
            ],
            caller,
        )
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
    pub bind_group_updates: [u64; 4],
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
    fn mark_batch(&mut self, pipeline: Pipeline) {
        let label = match pipeline {
            Pipeline::SimpleQuad | Pipeline::Quad | Pipeline::GradientQuad => {
                debug_labels::MARKER_DRAW_QUADS
            }
            Pipeline::Glyph(_) | Pipeline::PrivateGlyph(_) => debug_labels::MARKER_DRAW_GLYPHS,
            Pipeline::Sprite(_) | Pipeline::BgImage(_) | Pipeline::External(_) => {
                debug_labels::MARKER_DRAW_SPRITES
            }
            Pipeline::Custom(_) => debug_labels::MARKER_DRAW_MATERIAL,
            Pipeline::RenderSlot(_) => debug_labels::MARKER_DRAW_SLOT,
            Pipeline::Layer(_) => debug_labels::MARKER_LAYER_COMPOSITE,
            Pipeline::Backdrop(_) => debug_labels::MARKER_BACKDROP_COMPOSITE,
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
        self.stats.bind_group_updates[index as usize] += 1;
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
    size: [u32; 2],
    scissor: [u32; 4],
    viewport: [f32; 6],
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
        Self {
            pass,
            size,
            scissor: full_scissor(size),
            viewport: full_viewport(size),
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
        self.scissor = scissor;
        self
    }

    /// Supplies the caller's already-set `[x, y, width, height, min_depth, max_depth]`.
    /// Render-slot scissors are computed in this viewport, which is restored after each callback.
    /// Render backdrop blur in a separate full attachment for each sub-viewport.
    #[must_use]
    pub fn with_viewport(mut self, viewport: [f32; 6]) -> Self {
        self.viewport = viewport;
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

fn intersect_scissor(a: [u32; 4], b: [u32; 4]) -> Option<[u32; 4]> {
    let [x, y] = [a[0].max(b[0]), a[1].max(b[1])];
    let right = a[0].saturating_add(a[2]).min(b[0].saturating_add(b[2]));
    let bottom = a[1].saturating_add(a[3]).min(b[1].saturating_add(b[3]));
    (right > x && bottom > y).then(|| [x, y, right - x, bottom - y])
}

pub(super) fn full_scissor([width, height]: [u32; 2]) -> [u32; 4] {
    [0, 0, width, height]
}

pub(super) fn full_viewport([width, height]: [u32; 2]) -> [f32; 6] {
    [0.0, 0.0, width as f32, height as f32, 0.0, 1.0]
}

pub(super) fn validate_backdrop_viewport(
    size: [u32; 2],
    viewport: [f32; 6],
    [x, y, width, height]: [u32; 4],
) -> Result<(), RenderError> {
    if viewport != full_viewport(size) {
        return Err(RenderError::UnsupportedBackdropViewport);
    }
    if x.checked_add(width).is_none_or(|right| right > size[0])
        || y.checked_add(height).is_none_or(|bottom| bottom > size[1])
    {
        return Err(RenderError::InvalidBackdropScissor);
    }
    Ok(())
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
    /// a callback to [`Self::prepare_layers_with_slots`].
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
        let attachment_size = pass.size;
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
                || pass.viewport != full_viewport(attachment_size)
                || (!frame.signature.world_space
                    && screen_plane(projection) != screen_plane(screen)))
        {
            return Err(RenderError::SandboxProjection);
        }
        if state.resources.is_empty() {
            return Ok(());
        }
        if let Some(backdrop) = &state.backdrop {
            validate_backdrop_viewport(attachment_size, pass.viewport, pass.scissor)?;
            if screen_plane(projection) != screen_plane(screen) {
                return Err(RenderError::UnsupportedBackdropProjection);
            }
            backdrop.check_prepared_for(attachment_size, pass.scissor)?;
            validate_backdrop_extent(attachment_size, frame.viewport_size)?;
        }
        if state.layers.as_ref().is_some_and(|layers| !layers.ready) {
            return Err(RenderError::LayersNotPrepared);
        }
        self.validate_attachment_size(attachment_size)?;
        if state.backdrop.is_some() {
            // wgpu cannot report the pass's dynamic state. Apply the validated region so the
            // composite uses the same window coordinates as the capture.
            let [x, y, width, height, min, max] = pass.viewport;
            pass.pass.set_viewport(x, y, width, height, min, max);
            let [x, y, width, height] = pass.scissor;
            pass.pass.set_scissor_rect(x, y, width, height);
            pass.stats.scissor_updates += 1;
        }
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
                let viewport = full_viewport(frame.pixel_extent);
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
            if let Some(key) = self.isolated_layer_target() {
                for layer in &state.geometry.layers.draws {
                    if let Some(pixels) = layer.pixels {
                        stage(
                            RecordTarget::layer(key, pixels, frame.signature.scale),
                            full_viewport(pixels.size),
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
        // Isolated attachments are linear, but their glyph coverage must match the root blend.
        let root_blends_in_srgb = state.target_encoding == ColorTransfer::Srgb
            && !frame.signature.target.color_format().is_srgb();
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
                state.glyph_display_transfer == ColorTransfer::Srgb && !root_blends_in_srgb,
                frame.signature.world_space && !target.is_layer,
                self.gamma.is_tuned(),
                exact_glyph_grid,
            ) | Globals::dither_flags(target.key.color_format())
                | Globals::headroom_flags(target.headroom())
                | (u32::from(target.is_layer) * Globals::ISOLATED_ATTACHMENT),
            primitive_aux_start: state.geometry.instances.extra_start(),
            gamma_ratios: self.gamma.gamma_ratios,
            glyph_contrast: self.gamma.contrast,
            reserved: [0; 3],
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
        let viewport = recording.viewport;
        let frame = state
            .prepared
            .as_ref()
            .ok_or(RenderError::LayersNotPrepared)?;
        let globals = self.globals(state, frame, target, viewport);
        let mut uniforms = None;
        let mut active_transform = None;
        let mut active_pipeline = None;
        let mut active_scissor = recording.scissor;
        let pipelines = self.pipelines.get(&target.key);
        let mut index = batches.start;
        while index < batches.end {
            let batch_index = index;
            let batch = &state.geometry.batcher.batches[index];
            let resources = &state.resources[index];
            index = self.next_batch(state, index);
            if matches!(resources, BatchResources::Inactive) {
                continue;
            }
            let label =
                state
                    .geometry
                    .labels
                    .as_ref()
                    .and_then(|labels| match batch.key.pipeline {
                        Pipeline::Layer(id) => labels.layers.label(id),
                        Pipeline::Backdrop(id) => labels.backdrops.label(id),
                        Pipeline::Custom(_) | Pipeline::External(_) | Pipeline::RenderSlot(_) => {
                            // A merged draw is represented by its first labelled instance.
                            state.geometry.batcher.permutation
                                [batch.start as usize..batch.end as usize]
                                .iter()
                                .find_map(|&item| labels.items.label(item))
                        }
                        _ => None,
                    });
            if let BatchResources::RenderSlot(id) = *resources {
                let Some(callback) = callback.as_deref_mut() else {
                    continue;
                };
                let entry = state.geometry.render_slots[id];
                let transform = state.geometry.transforms[batch.key.transform];
                let Some(scissor) =
                    entry.scissor(viewport, recording.scissor, target.view_proj, transform)
                else {
                    continue;
                };
                pass.mark_batch(batch.key.pipeline);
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
                        RenderSlotCall {
                            id: entry.id,
                            bounds: entry.bounds,
                            scissor_px: scissor,
                            target: target.key,
                            backdrop_prefix: target.backdrop_prefix,
                        },
                        slot_pass,
                    );
                }
                let [x, y, width, height, min_depth, max_depth] = viewport;
                pass.pass
                    .set_viewport(x, y, width, height, min_depth, max_depth);
                let [x, y, width, height] = recording.scissor;
                pass.set_scissor_rect(x, y, width, height);
                pass.pass.set_blend_constant(recording.blend_constant);
                pass.pass.set_stencil_reference(recording.stencil_reference);
                pass.pipeline = None;
                pass.texture = None;
                active_transform = None;
                active_pipeline = None;
                active_scissor = recording.scissor;
                continue;
            }
            let mut layer_blend = None;
            if let BatchResources::Layer(id) = *resources {
                let layer = &state.geometry.layers.draws[id];
                if layer.pixels.is_none() {
                    continue;
                }
                let filtered = layer.is_filtered();
                if !target.coverage_only && layer.composites_scene() {
                    layer_blend = Some(
                        self.backdrop_pipelines
                            .as_ref()
                            .expect("backdrop pipelines")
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
                    let filtered = filtered && !(target.coverage_only && layer.composites_scene());
                    if mode != BlendMode::SrcOver || filtered {
                        layer_blend = Some(&self.layer_pipelines[&(target.key, mode, filtered)]);
                    }
                }
            }
            let BatchKey {
                pipeline,
                transform,
                scissor,
                vertex_count,
                ..
            } = batch.key;
            let scissor = if let Some(scissor) = scissor {
                let mapped = match scissor {
                    HardwareScissor::Pixels(rect) => target.pixels.scissor(rect),
                    HardwareScissor::Logical(bits) => {
                        let clip = HardwareScissor::to_bounds(bits);
                        if target.is_layer {
                            material_scissor(clip, frame.signature.scale, None)
                                .and_then(|rect| target.pixels.scissor(rect))
                        } else {
                            project_material_scissor(
                                clip,
                                target.view_proj,
                                viewport,
                                target.pixels.size,
                            )
                        }
                    }
                };
                let Some(rect) = mapped.and_then(|rect| intersect_scissor(rect, recording.scissor))
                else {
                    continue;
                };
                rect
            } else {
                recording.scissor
            };
            if uniforms.is_none() {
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
                retained.retain(range.pin.clone(), &self.pass_pin_pool);
                uniforms = Some(range);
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
            if active_pipeline != Some(pipeline) {
                pass.mark_batch(pipeline);
                let pipelines = pipelines.expect("pipelines for a drawable batch");
                let indexed = match pipeline {
                    Pipeline::GradientQuad => Some(IndexedPaint::Gradient),
                    Pipeline::BgImage(_) => Some(IndexedPaint::BgImage),
                    _ => None,
                };
                match resources {
                    BatchResources::Quad => {
                        pass.set_pipeline(match pipeline {
                            Pipeline::SimpleQuad => pipelines.simple_quad(),
                            Pipeline::GradientQuad => pipelines.paint(IndexedPaint::Gradient),
                            _ => pipelines.quad(),
                        });
                    }
                    BatchResources::Sprite(id) | BatchResources::External(id) => {
                        let binding = state.revisions.textures[id]
                            .binding
                            .as_ref()
                            .expect("prepared texture binding")
                            .current_binding()?;
                        if let Some(owner) = binding.owner {
                            retained.retain(owner, &self.pass_pin_pool);
                        }
                        pass.set_texture(Cow::Owned(binding.group));
                        pass.set_pipeline(match pipeline {
                            Pipeline::Sprite(_) => pipelines.sprite(),
                            Pipeline::BgImage(_) => pipelines.paint(IndexedPaint::BgImage),
                            _ => pipelines.external(),
                        });
                    }
                    BatchResources::Glyph { binding, distance } => {
                        retained.retain(state.glyph_pins.clone(), &self.pass_pin_pool);
                        let pipeline = if *distance {
                            pipelines.distance_glyph()
                        } else {
                            pipelines.glyph()
                        };
                        pass.set_pipeline(pipeline);
                        pass.set_texture(Cow::Borrowed(binding));
                    }
                    BatchResources::Backdrop(index) => {
                        let pipelines = self
                            .backdrop_pipelines
                            .as_ref()
                            .expect("backdrop pipelines");
                        if target.coverage_only {
                            pass.set_pipeline(pipelines.coverage());
                        } else {
                            let blend = pipelines.composite(target.key);
                            pass.set_pipeline(&blend.first);
                            layer_blend = Some(blend);
                            let backdrop = state.backdrop.as_ref().expect("backdrop state");
                            let binding = backdrop.binding(*index);
                            retained.retain(binding.pin.clone(), &self.pass_pin_pool);
                            pass.set_bind_group(1, &binding.group, &[]);
                        }
                    }
                    BatchResources::Layer(id) => {
                        let draw = &state.geometry.layers.draws[*id];
                        let layer = state.layers.as_ref().expect("layer state").textures[*id]
                            .as_ref()
                            .expect("prepared layer texture");
                        if target.coverage_only && draw.composites_scene() && draw.is_filtered() {
                            let coverage_pipeline = self
                                .backdrop_pipelines
                                .as_ref()
                                .and_then(|pipelines| pipelines.filtered_scene_coverage.as_ref())
                                .expect("filtered scene coverage pipeline");
                            pass.set_pipeline(coverage_pipeline);
                            pass.set_bind_group(1, &layer.binding, &[]);
                        } else {
                            pass.set_pipeline(
                                layer_blend
                                    .map_or_else(|| pipelines.external(), |blend| &blend.first),
                            );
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
                    BatchResources::Custom(material) => {
                        let material = if !target.is_layer && target.key != frame.signature.target {
                            let backdrop = state.backdrop.as_ref().expect("backdrop prefix");
                            &backdrop.prefix_materials[&batch_index]
                        } else {
                            material
                        };
                        pass.set_pipeline(&material.pipeline);
                        let groups = material
                            .extra_groups
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        for (index, group) in groups.iter().enumerate() {
                            if let Some(group) = group {
                                pass.set_bind_group(index as u32 + 1, group, &[]);
                            }
                        }
                    }
                    BatchResources::Inactive | BatchResources::RenderSlot(_) => continue,
                }
                if let Some(indexed) = indexed {
                    let buffers = state
                        .paint_buffers
                        .as_ref()
                        .expect("prepared indexed paint");
                    pass.set_bind_group(indexed.group(), buffers.binding(indexed), &[]);
                }
                active_pipeline = Some(pipeline);
            }
            pass.draw(
                label,
                0..vertex_count,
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
        if active_scissor != recording.scissor {
            let [x, y, w, h] = recording.scissor;
            pass.set_scissor_rect(x, y, w, h);
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn backdrop_viewport_requires_full_attachment_and_bounded_scissor() {
    let size = [100, 80];
    let full = full_viewport(size);
    assert!(validate_backdrop_viewport(size, full, [9, 8, 91, 72]).is_ok());
    assert!(matches!(
        validate_backdrop_viewport(size, [4.0, 6.0, 96.0, 74.0, 0.0, 1.0], full_scissor(size)),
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
        entry.scissor(viewport, caller, ortho_projection(64.0, 64.0), transform),
        Some([40, 44, 40, 40])
    );
    assert_eq!(
        entry.scissor(
            viewport,
            [0, 0, 12, 12],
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
            assert_eq!(bind_group_updates, [2, 10, 0, 0]);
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
                submission_index: Some(submit),
                timeout: None,
            })
            .unwrap();
        assert_eq!(completed.load(Ordering::Relaxed), 1);
        assert!(leases.iter().all(|lease| lease.strong_count() == 0));
    }
}
