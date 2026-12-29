//! Compile paint scopes into texture-backed groups and record their dependency-ordered pre-pass.

use std::ops::Range;

use fret_render::{
    BlendMode, Color as UiColor, ColorTransfer, LayerEffect, Rect, UvRect, layer_pixel_bounds,
};
use wgpu::{Color, LoadOp, TextureUsages as Usage};

use super::backdrop::{CaptureUploads, FilterPins, LayerFilterKey, LayerFilters};
use super::instances::{ImageInstance, unit_opacity};
use super::record::{
    CaptureSlots, RenderSlotCall, full_scissor, full_viewport, validate_backdrop_extent,
    validate_backdrop_viewport,
};
use super::snap::screen_plane;
use super::{
    BackdropSource, BatchKey, BatchResources, Bounds, ClipState, Geometry, IDENTITY, Matrix,
    PassTargetKey, Pipeline, PreparedPass, RenderError, TextureSamplerDesc, UiPassState,
    WgpuUiRenderer, mul, ortho_projection, pixel_area,
};
use crate::debug_labels::{self, EncoderDebugGroup};
use crate::{FrameRingUpload, UiRenderPass, batch::Batch};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PixelRegion {
    pub(super) origin: [i64; 2],
    pub(super) size: [u32; 2],
}

impl PixelRegion {
    pub(super) fn attachment(size: [u32; 2]) -> Self {
        Self {
            origin: [0; 2],
            size,
        }
    }

    pub(super) fn crop(bounds: Bounds, scale: f32, extent: [u32; 2]) -> Option<Self> {
        let [min, max] = layer_pixel_bounds([bounds.min, bounds.max], 0.0, scale)?;
        Self::from_edges(
            min.map(|v| v.max(0)),
            std::array::from_fn(|i| max[i].min(i64::from(extent[i]))),
        )
    }

    fn from_edges(origin: [i64; 2], end: [i64; 2]) -> Option<Self> {
        let size = std::array::from_fn(|i| {
            u32::try_from(end[i].saturating_sub(origin[i]).max(0)).unwrap_or(u32::MAX)
        });
        (!size.contains(&0)).then_some(Self { origin, size })
    }

    fn end(self) -> [i64; 2] {
        std::array::from_fn(|i| self.origin[i].saturating_add(i64::from(self.size[i])))
    }

    fn offset_of(self, region: Self) -> [u32; 2] {
        std::array::from_fn(|i| (region.origin[i] - self.origin[i]) as u32)
    }

    fn intersection(self, other: Self) -> Option<Self> {
        let (a, b) = (self.end(), other.end());
        Self::from_edges(
            std::array::from_fn(|i| self.origin[i].max(other.origin[i])),
            std::array::from_fn(|i| a[i].min(b[i])),
        )
    }

    fn union(self, other: Self) -> Self {
        let (a, b) = (self.end(), other.end());
        Self::from_edges(
            std::array::from_fn(|i| self.origin[i].min(other.origin[i])),
            std::array::from_fn(|i| a[i].max(b[i])),
        )
        .expect("nonempty layer bounds")
    }

    fn logical(self, scale: f32) -> Rect {
        let [x, y] = self.origin.map(|value| value as f32 / scale);
        let [width, height] = self.size.map(|value| value as f32 / scale);
        Rect::new(x, y, width, height)
    }

    pub(super) fn scissor(self, [x, y, width, height]: [i32; 4]) -> Option<[u32; 4]> {
        let overlap = self.intersection(Self {
            origin: [x.into(), y.into()],
            size: [width as u32, height as u32],
        })?;
        let [x, y] = self.offset_of(overlap);
        Some([x, y, overlap.size[0], overlap.size[1]])
    }
}

/// Attachment-dependent state for recording root and isolated ranges of the same instance stream.
#[derive(Debug, Clone, Copy)]
pub(super) struct RecordTarget {
    pub(super) key: PassTargetKey,
    pub(super) view_proj: Matrix,
    pub(super) pixels: PixelRegion,
    pub(super) scissor: [u32; 4],
    pub(super) hdr_white_scale: f32,
    hdr_headroom: Option<f32>,
    pub(super) target_encoding: ColorTransfer,
    pub(super) is_layer: bool,
    pub(super) coverage_only: bool,
    pub(super) scene_underlay: bool,
    pub(super) backdrop_prefix: bool,
}

impl RecordTarget {
    pub(super) fn root(
        state: &UiPassState,
        frame: &PreparedPass,
        size: [u32; 2],
        projection: Matrix,
    ) -> Self {
        Self {
            key: frame.signature.target,
            view_proj: if frame.signature.world_space {
                frame
                    .surface
                    .world_clip_matrix(projection)
                    .unwrap_or([[0.0; 4]; 4])
            } else {
                screen_plane(projection)
            },
            pixels: PixelRegion::attachment(size),
            scissor: full_scissor(size),
            hdr_white_scale: state.hdr_white_scale,
            hdr_headroom: state.hdr_headroom,
            target_encoding: state.target_encoding,
            is_layer: false,
            coverage_only: false,
            scene_underlay: false,
            backdrop_prefix: false,
        }
    }

    pub(super) fn layer(key: PassTargetKey, pixels: PixelRegion, scale: f32) -> Self {
        let rect = pixels.logical(scale);
        let mut translation = IDENTITY;
        translation[3] = [-rect.x, -rect.y, 0.0, 1.0];
        let projection = screen_plane(ortho_projection(rect.width, rect.height));
        Self {
            key,
            view_proj: mul(projection, translation),
            pixels,
            scissor: full_scissor(pixels.size),
            hdr_white_scale: 1.0,
            hdr_headroom: None,
            target_encoding: ColorTransfer::Linear,
            is_layer: true,
            coverage_only: false,
            scene_underlay: false,
            backdrop_prefix: false,
        }
    }

    pub(super) fn encoding(self) -> u32 {
        if self.key.color_format().is_srgb() {
            1
        } else if self.target_encoding == ColorTransfer::Srgb {
            2
        } else {
            0
        }
    }

    pub(super) fn white_scale(self) -> f32 {
        if matches!(
            self.key.color_format(),
            wgpu::TextureFormat::Rgba16Float
                | wgpu::TextureFormat::Rgba32Float
                | wgpu::TextureFormat::Rgb10a2Unorm
        ) {
            self.hdr_white_scale
        } else {
            1.0
        }
    }

    pub(super) fn headroom(self) -> Option<f32> {
        self.hdr_headroom.map(|headroom| {
            if self.encoding() == 0
                && matches!(
                    self.key.color_format(),
                    wgpu::TextureFormat::Rgba16Float | wgpu::TextureFormat::Rgba32Float
                )
            {
                headroom
            } else {
                1.0
            }
        })
    }

    fn pass_pixels(self) -> u64 {
        let [_, _, width, height] = self.scissor;
        pixel_area([width, height])
    }
}

#[derive(Debug)]
pub(super) struct LayerDraw {
    pub(super) parent: u32,
    depth: u32,
    depths: [usize; 2],
    instance: usize,
    end_instance: usize,
    bounds: Option<Bounds>,
    has_content: bool,
    composite_clip: Option<u32>,
    pub(super) opacity: f32,
    pub(super) backing: Option<wgpu::Extent3d>,
    pub(super) requires_capture: bool,
    restore_clip: Option<(ClipState, ClipState)>,
    clip_bounds: Bounds,
    source_clip: Bounds,
    needs_parent_scene: bool,
    pub(super) blend_mode: BlendMode,
    pub(super) effect: LayerEffect,
    pub(super) pixels: Option<PixelRegion>,
    pub(super) batches: Range<usize>,
}

impl LayerDraw {
    pub(super) fn uses_parent_scene(&self) -> bool {
        self.needs_parent_scene
    }

    pub(super) fn composites_scene(&self) -> bool {
        self.uses_parent_scene() && !self.effect.is_spatial()
    }

    pub(super) fn reads_parent_prefix(&self) -> bool {
        self.uses_parent_scene() || self.blend_mode.reads_destination()
    }

    pub(super) fn is_filtered(&self) -> bool {
        self.effect.color_matrix.is_some()
    }

    fn defers_clip(&self) -> bool {
        self.blend_mode.clips_layer_composite() || self.effect.is_spatial()
    }

    fn transparent_source_affects_destination(&self) -> bool {
        self.blend_mode.clears_without_source()
            || self.opacity > 0.0
                && self
                    .effect
                    .color_matrix
                    .is_some_and(|matrix| matrix.rows[3][4] > 0.0)
    }
}

#[derive(Debug, Default)]
pub(super) struct LayerGeometry {
    scope: u32,
    hidden_depths: Vec<[usize; 2]>,
    // Open layers awaiting their first drawable form a suffix of draws.
    pending_start: Option<usize>,
    pub(super) active_count: usize,
    pub(super) draws: Vec<LayerDraw>,
}

impl LayerGeometry {
    pub(super) fn clear(&mut self) {
        self.scope = 0;
        self.hidden_depths.clear();
        self.pending_start = None;
        self.active_count = 0;
        self.draws.clear();
    }

    pub(super) fn count(&self) -> usize {
        self.draws.len()
    }

    pub(super) fn scope(&self) -> u32 {
        self.scope
    }

    pub(super) fn depth(&self) -> u32 {
        self.current().map_or(0, |index| self.draws[index].depth)
    }

    fn current(&self) -> Option<usize> {
        self.scope.checked_sub(1).map(|index| index as usize)
    }

    pub(super) fn is_hidden(&self) -> bool {
        !self.hidden_depths.is_empty()
    }

    pub(super) fn depths(&self) -> Option<[usize; 2]> {
        self.hidden_depths
            .last()
            .copied()
            .or_else(|| self.current().map(|index| self.draws[index].depths))
    }

    pub(super) fn include(&mut self, visible: Bounds) {
        if let Some(index) = self.current() {
            let layer = &mut self.draws[index];
            layer.has_content = true;
            layer.bounds = Some(layer.bounds.map_or(visible, |prior| prior.union(visible)));
        }
    }

    pub(super) fn include_backdrop(&mut self, sample_bounds: Bounds) {
        if let Some(index) = self.current() {
            let layer = &mut self.draws[index];
            layer.requires_capture = true;
            layer.needs_parent_scene = layer.blend_mode == BlendMode::SrcOver;
            self.include(sample_bounds);
        }
    }

    pub(super) fn bind_batches(&mut self, id: u32, index: usize, batches: &[Batch]) -> &LayerDraw {
        let layer = &mut self.draws[id as usize];
        debug_assert_eq!(batches[index].start as usize, layer.instance);
        // Each scope is a segment boundary. Sorting within a scope keeps its instance range.
        layer.batches =
            index + 1..batches.partition_point(|b| (b.start as usize) < layer.end_instance);
        layer
    }
}

#[cfg(test)]
mod geometry_tests;

impl Geometry {
    pub(super) fn push_layer(
        &mut self,
        opacity: f32,
        blend_mode: BlendMode,
        bounds: Rect,
        (clip, surface_clip): (ClipState, ClipState),
        transform: usize,
        effect: Option<LayerEffect>,
    ) {
        let depths = [self.clips.len(), self.transform_stack.len()];
        let opacity = unit_opacity(opacity);
        if self.layers.is_hidden()
            || clip.rect.is_empty()
            || (opacity == 0.0 && !blend_mode.clears_without_source())
        {
            self.layers.hidden_depths.push(depths);
            return;
        }
        let effect = effect.unwrap_or_default();
        let scope_clip = self
            .layers
            .current()
            .map_or(surface_clip.rect, |id| self.layers.draws[id].source_clip);
        let source_clip = if effect.is_spatial() {
            let [min, max] =
                effect.required_source([clip.rect.min, clip.rect.max], self.sandbox_scale);
            Bounds { min, max }
        } else {
            scope_clip
        };
        let hint_clip = if effect.is_spatial() {
            ClipState::new(source_clip)
        } else {
            clip
        };
        let bounds = self.clipped_bounds(Bounds::from_rect(bounds), hint_clip, transform);
        let index = self.layers.count();
        self.layers.pending_start.get_or_insert(index);
        self.layers.draws.push(LayerDraw {
            parent: self.layers.scope,
            depth: self.layers.depth() + 1,
            depths,
            instance: 0,
            end_instance: 0,
            bounds,
            has_content: false,
            composite_clip: Some(clip.chain),
            clip_bounds: clip.rect,
            source_clip,
            restore_clip: None,
            opacity,
            backing: None,
            requires_capture: false,
            needs_parent_scene: false,
            blend_mode,
            effect,
            pixels: None,
            batches: 0..0,
        });
        self.layers.scope = index as u32 + 1;
    }

    pub(super) fn defer_layer_clip(&mut self, clips: (ClipState, ClipState)) -> Option<ClipState> {
        if let Some(index) = self.layers.current().filter(|_| !self.layers.is_hidden())
            && self.layers.draws[index].defers_clip()
        {
            let layer = &mut self.layers.draws[index];
            layer.restore_clip = Some(clips);
            return Some(ClipState::new(layer.source_clip));
        }
        None
    }

    pub(super) fn emit_pending_layer_composites(&mut self) {
        let Some(start) = self.layers.pending_start.take() else {
            return;
        };
        let bounds = Rect::default();
        // Emit each enclosing barrier before the first drawable in its layer.
        for index in start..self.layers.count() {
            let layer = &self.layers.draws[index];
            let clip = if layer.defers_clip() {
                layer
                    .composite_clip
                    .map_or(0, |chain| self.materialize_clip(chain))
            } else {
                0
            };
            let layer = &mut self.layers.draws[index];
            layer.instance = self.instances.len();
            let mut key = BatchKey::quad(Pipeline::Layer(index as u32), 0);
            key.scope = layer.parent;
            self.batcher.push(key, Bounds::from_rect(bounds));
            self.instances.push(&ImageInstance::new(
                bounds,
                UiColor::WHITE.modulate_alpha(layer.opacity),
                UvRect::FULL,
                clip,
                ImageInstance::ISOLATED_LAYER_FLAGS,
            ));
        }
    }

    pub(super) fn pop_layer(&mut self) -> Result<Option<(ClipState, ClipState)>, RenderError> {
        if self.layers.depths() != Some([self.clips.len(), self.transform_stack.len()]) {
            return Err(RenderError::UnbalancedDrawList);
        }
        if self.layers.hidden_depths.pop().is_some() {
            return Ok(None);
        }
        let index = self
            .layers
            .current()
            .ok_or(RenderError::UnbalancedDrawList)?;
        let restore_clip = self.layers.draws[index].restore_clip;
        if self.layers.draws[index].transparent_source_affects_destination() {
            self.emit_pending_layer_composites();
        }
        self.layers.scope = self.layers.draws[index].parent;
        if let Some(start) = self.layers.pending_start {
            debug_assert_eq!(index + 1, self.layers.draws.len());
            self.layers.draws.pop();
            if index == start {
                self.layers.pending_start = None;
            }
            return Ok(restore_clip);
        }
        let layer = &mut self.layers.draws[index];
        layer.end_instance = self.instances.len();
        let visible = layer.has_content || layer.transparent_source_affects_destination();
        let outset = layer.effect.outer_outset();
        let has_spatial = layer.effect.is_spatial();
        layer.bounds = layer.bounds.map(|bounds| {
            if has_spatial {
                Bounds {
                    min: bounds.min.map(|edge| edge - outset),
                    max: bounds.max.map(|edge| edge + outset),
                }
            } else {
                bounds.intersection(layer.clip_bounds)
            }
        });
        let contributes_color =
            !layer.blend_mode.is_destination_mask() && !layer.blend_mode.clears_without_source();
        let bounds = (visible && contributes_color)
            .then_some(layer.bounds)
            .flatten()
            .map(|bounds| bounds.intersection(layer.clip_bounds))
            .filter(|bounds| !bounds.is_empty());
        let requires_capture = layer.requires_capture || layer.reads_parent_prefix();
        let uses_parent_scene = layer.uses_parent_scene();
        if let Some(parent) = self.layers.current() {
            let parent = &mut self.layers.draws[parent];
            parent.requires_capture |= requires_capture;
            parent.needs_parent_scene |=
                uses_parent_scene && parent.blend_mode == BlendMode::SrcOver;
        }
        if let Some(bounds) = bounds {
            self.layers.include(bounds);
        }
        Ok(restore_clip)
    }

    pub(super) fn finalize_layers(
        &mut self,
        scale: f32,
        extent: [u32; 2],
        max_dimension: u32,
        previous: Option<&LayerState>,
    ) -> Result<(), RenderError> {
        for index in 0..self.layers.count() {
            let layer = &self.layers.draws[index];
            let parent_pixels = layer
                .parent
                .checked_sub(1)
                .map_or(Some(PixelRegion::attachment(extent)), |parent| {
                    self.layers.draws[parent as usize].pixels
                });
            let pixels = parent_pixels.and_then(|parent| {
                let clears_parent = layer.parent != 0 && layer.blend_mode.clears_without_source();
                if layer.effect.is_spatial() {
                    let work = layer.bounds.and_then(|bounds| {
                        let bounds = bounds.intersection(layer.source_clip);
                        let [min, max] = layer_pixel_bounds([bounds.min, bounds.max], 0.0, scale)?;
                        PixelRegion::from_edges(min, max)
                    });
                    if clears_parent {
                        Some(work.map_or(parent, |work| work.union(parent)))
                    } else {
                        work.filter(|work| work.intersection(parent).is_some())
                    }
                } else if clears_parent {
                    Some(parent)
                } else if layer.has_content || layer.transparent_source_affects_destination() {
                    let bounds = layer.bounds?;
                    let [min, max] = layer_pixel_bounds([bounds.min, bounds.max], 0.0, scale)?;
                    let end = parent.end();
                    PixelRegion::from_edges(
                        std::array::from_fn(|i| min[i].max(parent.origin[i])),
                        std::array::from_fn(|i| max[i].min(end[i])),
                    )
                } else {
                    None
                }
            });
            let Some(pixels) = pixels else { continue };
            super::GpuAdmissionResource::AttachmentDimension
                .check(u64::from(pixels.size[0].max(pixels.size[1])), max_dimension)?;
            self.layers.active_count += 1;
            let layer = &mut self.layers.draws[index];
            layer.pixels = Some(pixels);
            let previous = previous
                .and_then(|layers| layers.textures.get(index))
                .and_then(Option::as_ref)
                .map(|texture| texture.view.texture().size());
            let backing = bucket_extent(pixels.size, previous, max_dimension);
            layer.backing = Some(backing);
            self.instances
                .set_bounds(layer.instance, pixels.logical(scale));
            self.instances.set_image_uv(
                layer.instance,
                UvRect {
                    u1: pixels.size[0] as f32 / backing.width as f32,
                    v1: pixels.size[1] as f32 / backing.height as f32,
                    ..UvRect::FULL
                },
            );
            if let Some(matrix) = layer.effect.color_matrix {
                let instance = layer.instance;
                let clip = if layer.defers_clip() {
                    0
                } else {
                    layer
                        .composite_clip
                        .map_or(0, |chain| self.materialize_clip(chain))
                };
                self.instances.set_layer_filter(instance, &matrix, clip);
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct LayerTexture {
    pub(super) view: wgpu::TextureView,
    pub(super) binding: wgpu::BindGroup,
    pub(super) destination: Option<wgpu::TextureView>,
    pub(super) coverage_source: Option<wgpu::BindGroup>,
    filters: Option<Box<LayerFilters>>,
    pub(super) coverage: Option<LayerCoverage>,
    pub(super) scene_mask_binding: Option<wgpu::BindGroup>,
    scene_mask_parent: Option<usize>,
}

#[derive(Debug)]
pub(super) struct LayerCoverage {
    view: wgpu::TextureView,
    seed: wgpu::TextureView,
    pub(super) binding: wgpu::BindGroup,
}

#[derive(Debug, Default)]
pub(super) struct LayerState {
    pub(super) textures: Vec<Option<LayerTexture>>,
    pub(super) ready: bool,
    cacheable: bool,
    confirmed: Option<[u32; 2]>,
    filter_pins: FilterPins,
}

impl LayerState {
    pub(super) fn resize(&mut self, count: usize, cacheable: bool) {
        self.textures.resize_with(count, || None);
        self.ready = false;
        self.cacheable = cacheable;
        self.confirmed = None;
    }

    fn resolve_filter_uploads(&mut self, submitted: bool) {
        for layer in self.textures.iter_mut().flatten() {
            if let Some(filters) = &mut layer.filters {
                filters.resolve_uploads(submitted);
            }
        }
    }

    pub(super) fn retire_replaced(
        &mut self,
        draws: &[LayerDraw],
        scale: f32,
        target: PassTargetKey,
    ) {
        for (slot, layer) in self.textures.iter_mut().zip(draws) {
            if slot.as_ref().is_some_and(|old| {
                layer.backing != Some(old.view.texture().size())
                    || old.coverage.is_some() != layer.uses_parent_scene()
                    || old.filters.as_ref().map(|filters| filters.key)
                        != layer.effect.is_spatial().then(|| {
                            LayerFilterKey::new(layer.effect, scale, layer.uses_parent_scene())
                        })
                    || old.destination.as_ref().map(|view| view.texture().format())
                        != layer.blend_mode.reads_destination().then(|| {
                            if layer.parent == 0 {
                                target.color_format()
                            } else {
                                old.view.texture().format()
                            }
                        })
            }) {
                *slot = None;
            }
        }
        for (index, layer) in draws.iter().enumerate() {
            let parent = scene_mask_parent(layer, draws);
            let parent_retired = parent.is_some_and(|parent| self.textures[parent].is_none());
            if let Some(slot) = &mut self.textures[index]
                && (slot.scene_mask_parent != parent || parent_retired)
            {
                slot.scene_mask_binding = None;
                slot.scene_mask_parent = None;
            }
        }
    }
}

/// A recorded layer prepass. Confirm after checking that its submission was accepted.
/// Dropping or aborting an unconfirmed prepass makes the next prepass encode it again.
#[must_use = "submit the prepass encoder and confirm its submission"]
#[derive(Debug)]
pub struct LayerPrepass<'state> {
    state: &'state mut UiPassState,
    candidate: Option<[u32; 2]>,
    recorded: bool,
    staged_filters: bool,
}

impl LayerPrepass<'_> {
    /// The state to use for recording UI in the same encoder or in submission order.
    pub fn state(&self) -> &UiPassState {
        self.state
    }

    /// Acknowledges an accepted submission. Check errors before calling this method.
    /// A wgpu submission index alone does not prove acceptance.
    pub fn submitted(self, _submission: &wgpu::SubmissionIndex) {
        self.confirm_submitted();
    }

    /// Publishes the prepass after checking acceptance with [`crate::submit_checked`]
    /// or the caller's submission error scopes.
    pub fn confirm_submitted(mut self) {
        if let Some(extent) = self.candidate
            && let Some(layers) = &mut self.state.layers
        {
            layers.confirmed = Some(extent);
        }
        if self.staged_filters {
            if let Some(layers) = &mut self.state.layers {
                layers.resolve_filter_uploads(true);
            }
            if let Some(backdrop) = &mut self.state.backdrop {
                backdrop.resolve_uploads(true);
            }
        }
        self.recorded = false;
    }

    /// Rejects the prepass. Discard its encoder if it was never submitted.
    pub fn abort(self) {}
}

impl Drop for LayerPrepass<'_> {
    fn drop(&mut self) {
        if self.recorded {
            if let Some(layers) = &mut self.state.layers {
                layers.ready = false;
                layers.confirmed = None;
                if self.staged_filters {
                    layers.resolve_filter_uploads(false);
                }
            }
            if let Some(backdrop) = &mut self.state.backdrop {
                if self.staged_filters {
                    backdrop.resolve_uploads(false);
                }
                backdrop.invalidate();
            }
        }
    }
}

pub(super) fn scene_mask_parent(layer: &LayerDraw, draws: &[LayerDraw]) -> Option<usize> {
    (layer.blend_mode.is_destination_mask() || layer.blend_mode == BlendMode::SrcIn)
        .then(|| layer.parent.checked_sub(1).map(|parent| parent as usize))
        .flatten()
        .filter(|&parent| draws[parent].uses_parent_scene())
}

impl UiPassState {
    pub(super) fn drop_compositing_targets(&mut self) {
        self.layers = None;
        self.backdrop = None;
    }

    fn offscreen_attachment_bytes(&self) -> [u64; 3] {
        let layers = self.layers.as_ref().map_or(0, |layers| {
            layers
                .textures
                .iter()
                .flatten()
                .map(|layer| {
                    let color = texture_bytes(layer.view.texture());
                    let filters = layer
                        .filters
                        .as_ref()
                        .map_or(0, |filters| filters.attachment_bytes());
                    let destination = layer
                        .destination
                        .as_ref()
                        .map_or(0, |view| texture_bytes(view.texture()));
                    color
                        .saturating_add(filters)
                        .saturating_add(destination)
                        .saturating_add(layer.coverage.as_ref().map_or(0, |coverage| {
                            texture_bytes(coverage.view.texture())
                                .saturating_add(texture_bytes(coverage.seed.texture()))
                        }))
                })
                .fold(0, u64::saturating_add)
        });
        let backdrop = self
            .backdrop
            .as_ref()
            .map_or(0, |backdrop| backdrop.attachment_bytes());
        [layers, backdrop, self.presentation_attachment_bytes()]
    }
}

impl WgpuUiRenderer {
    /// Opts in to retaining a single top-level built-in quad layer across whole-prepare hits.
    /// Measure the baseline with [`Self::prepare_layers`] before choosing this path.
    pub fn prepare_layers_cached<'state>(
        &self,
        state: &'state mut UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        attachment_size: [u32; 2],
        source: BackdropSource<'_>,
    ) -> Result<LayerPrepass<'state>, RenderError> {
        self.check_recording_state(state)?;
        let candidate = state
            .layers
            .as_ref()
            .filter(|layers| layers.cacheable)
            .map(|_| attachment_size);
        let reused = candidate.is_some()
            && state
                .prepared
                .as_ref()
                .is_some_and(|frame| frame.reuse == super::PrepareReuseOutcome::Hit)
            && state
                .layers
                .as_ref()
                .is_some_and(|layers| layers.ready && layers.confirmed == candidate);
        if reused {
            let blit_pixels = state.presentation_blit_pixels(attachment_size);
            state.last_stats.reset_prepasses();
            state.last_stats.pass_pixel_traffic =
                pixel_area(attachment_size).saturating_add(blit_pixels);
            let resident = state.offscreen_attachment_bytes();
            state.last_stats.finish_attachment_stats(resident, 0);
        } else {
            self.prepare_layers(state, encoder, attachment_size, source)?;
        }
        Ok(LayerPrepass {
            state,
            candidate,
            recorded: !reused,
            staged_filters: false,
        })
    }

    /// Records isolated-layer and optional backdrop pre-passes before the main UI pass.
    /// Supply the main attachment's physical size and submit the pre-pass and UI in order.
    /// This uses the full attachment and scissor. For a narrower backdrop scissor, use
    /// [`Self::prepare_layers_with_viewport`].
    /// A `DstIn` layer masks earlier draws across its parent layer's full pixel footprint.
    /// At the root it masks only its declared bounds plus visible overflow, rounded to pixels.
    /// Ancestor clips still apply. Transparent source pixels, including an entirely empty mask,
    /// clear the destination within that footprint.
    /// `source` supplies the preceding scene when any backdrop is visible. With no visible
    /// isolated scopes or backdrop captures, this returns without encoding or allocating resources.
    /// To include host draws in the root capture, use [`Self::prepare_layers_with_slots`].
    /// Root custom materials replayed into a backdrop capture also need a pipeline for the
    /// single-sampled, depthless scene color target with the main target's cull mode.
    pub fn prepare_layers(
        &self,
        state: &mut UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        attachment_size: [u32; 2],
        source: BackdropSource<'_>,
    ) -> Result<(), RenderError> {
        self.prepare_layers_with_viewport(
            state,
            encoder,
            attachment_size,
            full_viewport(attachment_size),
            full_scissor(attachment_size),
            source,
        )
    }

    /// Records pre-passes using the viewport and scissor supplied to [`UiRenderPass`].
    /// Backdrop blur needs a full attachment viewport and the prepared screen projection.
    /// For a sub-viewport, render the scene and UI into a separate attachment of that size
    /// with a zero-origin viewport, then composite that attachment at the desired offset.
    /// For a full viewport with a narrower scissor, supply the same physical scissor to
    /// [`UiRenderPass::with_scissor`]. Only backdrop replay uses this scissor in the pre-pass.
    pub fn prepare_layers_with_viewport(
        &self,
        state: &mut UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        attachment_size: [u32; 2],
        viewport: [f32; 6],
        scissor: [u32; 4],
        source: BackdropSource<'_>,
    ) -> Result<(), RenderError> {
        self.prepare_layers_inner(
            state,
            encoder,
            (attachment_size, viewport, scissor),
            source,
            None,
            None,
        )
    }

    /// Records layer prepasses and replays visible root slots before a root scene reader.
    /// The callback may run again in the main pass. Use a replay-safe callback and a pipeline
    /// built for [`PassTargetKey::backdrop_prefix`], not the main pass's depth or MSAA state.
    pub fn prepare_layers_with_slots(
        &self,
        state: &mut UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        attachment_size: [u32; 2],
        source: BackdropSource<'_>,
        slots: impl for<'pass> FnMut(RenderSlotCall, &mut wgpu::RenderPass<'pass>),
    ) -> Result<(), RenderError> {
        self.prepare_layers_with_viewport_and_slots(
            state,
            encoder,
            attachment_size,
            (
                full_viewport(attachment_size),
                full_scissor(attachment_size),
            ),
            source,
            slots,
        )
    }

    /// Like [`Self::prepare_layers_with_viewport`], but also replays visible root slots using
    /// the same viewport and effective scissor as the main UI pass.
    pub fn prepare_layers_with_viewport_and_slots(
        &self,
        state: &mut UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        attachment_size: [u32; 2],
        (viewport, scissor): ([f32; 6], [u32; 4]),
        source: BackdropSource<'_>,
        mut slots: impl for<'pass> FnMut(RenderSlotCall, &mut wgpu::RenderPass<'pass>),
    ) -> Result<(), RenderError> {
        self.prepare_layers_inner(
            state,
            encoder,
            (attachment_size, viewport, scissor),
            source,
            None,
            Some(&mut slots),
        )
    }

    /// Records prepasses for a ring-prepared frame and stages any backdrop parameter changes
    /// in this encoder. Draw using the token's state in the same encoder, or submit the
    /// prepass before recording the main pass. Finish the ring before submission.
    pub fn prepare_layers_with_ring<'state>(
        &self,
        state: &'state mut UiPassState,
        upload: FrameRingUpload<'_>,
        attachment_size: [u32; 2],
        source: BackdropSource<'_>,
    ) -> Result<LayerPrepass<'state>, RenderError> {
        self.prepare_layers_staged(
            state,
            upload,
            (
                attachment_size,
                full_viewport(attachment_size),
                full_scissor(attachment_size),
            ),
            source,
            None,
        )
    }

    /// Like [`Self::prepare_layers_with_ring`], with explicit viewport, scissor and slot replay.
    pub fn prepare_layers_with_ring_and_slots<'state>(
        &self,
        state: &'state mut UiPassState,
        upload: FrameRingUpload<'_>,
        attachment_size: [u32; 2],
        (viewport, scissor): ([f32; 6], [u32; 4]),
        source: BackdropSource<'_>,
        mut slots: impl for<'pass> FnMut(RenderSlotCall, &mut wgpu::RenderPass<'pass>),
    ) -> Result<LayerPrepass<'state>, RenderError> {
        self.prepare_layers_staged(
            state,
            upload,
            (attachment_size, viewport, scissor),
            source,
            Some(&mut slots),
        )
    }

    fn prepare_layers_staged<'state>(
        &self,
        state: &'state mut UiPassState,
        upload: FrameRingUpload<'_>,
        region: ([u32; 2], [f32; 6], [u32; 4]),
        source: BackdropSource<'_>,
        slots: Option<&mut CaptureSlots<'_>>,
    ) -> Result<LayerPrepass<'state>, RenderError> {
        upload.ring.check_device(&self.device)?;
        self.prepare_layers_inner(
            state,
            upload.encoder,
            region,
            source,
            Some(upload.ring),
            slots,
        )
        .inspect_err(|_| {
            if let Some(layers) = &mut state.layers {
                layers.ready = false;
                layers.confirmed = None;
                layers.resolve_filter_uploads(false);
            }
            if let Some(backdrop) = &mut state.backdrop {
                backdrop.resolve_uploads(false);
                backdrop.invalidate();
            }
        })?;
        Ok(LayerPrepass {
            state,
            candidate: None,
            recorded: true,
            staged_filters: true,
        })
    }

    fn prepare_layers_inner(
        &self,
        state: &mut UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        (attachment_size, viewport, scissor): ([u32; 2], [f32; 6], [u32; 4]),
        source: BackdropSource<'_>,
        ring: Option<&mut crate::StagingRing>,
        slots: Option<&mut CaptureSlots<'_>>,
    ) -> Result<(), RenderError> {
        self.check_recording_state(state)?;
        let Some(frame) = &state.prepared else {
            return Ok(());
        };
        if frame.signature.sandbox.is_some()
            && (attachment_size != frame.pixel_extent || viewport != full_viewport(attachment_size))
        {
            return Err(RenderError::SandboxProjection);
        }
        let blit_pixels = state.presentation_blit_pixels(attachment_size);
        if state.last_stats.viewport_pixels == 0 {
            state.last_stats.set_draw_coverage(frame.pixel_extent, 0);
        }
        state.last_stats.reset_prepasses();
        state.last_stats.pass_pixel_traffic =
            pixel_area(attachment_size).saturating_add(blit_pixels);
        if state.layers.is_none() && state.backdrop.is_none() {
            let presentation = state.presentation_attachment_bytes();
            state
                .last_stats
                .finish_attachment_stats([0, 0, presentation], 0);
            return Ok(());
        }
        self.validate_attachment_size(attachment_size)?;
        let mut encoder = EncoderDebugGroup::new(encoder, debug_labels::GROUP_WGPU_PREPASS);
        let mut uploads = CaptureUploads {
            queue: frame.queue.clone(),
            ring,
        };
        let resident_before = state
            .offscreen_attachment_bytes()
            .into_iter()
            .fold(0, u64::saturating_add);
        if let Some(backdrop) = &mut state.backdrop {
            validate_backdrop_viewport(attachment_size, viewport, scissor)?;
            validate_backdrop_extent(attachment_size, frame.viewport_size)?;
            backdrop.invalidate();
            backdrop.validate_root_capture(
                self,
                frame.signature.target,
                attachment_size,
                source,
            )?;
        }
        let layer_target = self.isolated_layer_target();
        if let Some(layers) = &mut state.layers {
            layers.ready = false;
            layers.confirmed = None;
            self.prepare_layer_textures(
                &state.geometry.layers.draws,
                layers,
                layer_target,
                (frame.signature.target, frame.signature.scale),
            )?;
            layers.filter_pins.reuse();
        }
        let result = self.record_layer_prepasses(
            state,
            &mut encoder,
            (attachment_size, scissor),
            source,
            &mut uploads,
            slots,
        );
        if let Some(layers) = &mut state.layers {
            layers.filter_pins.retire(&mut encoder);
            layers.ready = result.is_ok();
        }
        result?;
        let resident = state.offscreen_attachment_bytes();
        state
            .last_stats
            .finish_attachment_stats(resident, resident_before);
        Ok(())
    }

    fn record_layer_prepasses(
        &self,
        state: &mut UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        region: ([u32; 2], [u32; 4]),
        source: BackdropSource<'_>,
        uploads: &mut CaptureUploads<'_>,
        slots: Option<&mut CaptureSlots<'_>>,
    ) -> Result<(), RenderError> {
        if state.layers.is_some() {
            let mut encoder = EncoderDebugGroup::new(encoder, debug_labels::GROUP_WGPU_LAYERS);
            self.for_each_layer_pass(state, |state, id, target, batches| {
                let mut group;
                let encoder = if let Some(label) = state
                    .geometry
                    .labels
                    .as_ref()
                    .and_then(|labels| labels.layers.label(id as u32))
                {
                    group = EncoderDebugGroup::new(&mut encoder, label);
                    &mut *group
                } else {
                    &mut *encoder
                };
                let view = &state.layers.as_ref().expect("layer state").textures[id]
                    .as_ref()
                    .expect("allocated isolated layer")
                    .view;
                self.record_capture_pass(
                    state,
                    encoder,
                    view,
                    (target, LoadOp::Clear(Color::TRANSPARENT)),
                    batches,
                    None,
                )?;
                state.last_stats.layer_pass_count += 1;
                state.last_stats.add_pass_pixels(target.pass_pixels());
                self.filter_layer(state, encoder, uploads, id)
            })?;
        }
        if state.backdrop.is_some() {
            self.prepare_root_backdrop(state, encoder, region, source, uploads, slots)?;
        }
        Ok(())
    }

    fn filter_layer(
        &self,
        state: &mut UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut CaptureUploads<'_>,
        id: usize,
    ) -> Result<(), RenderError> {
        let layers = state.layers.as_mut().expect("layer state");
        let texture = layers.textures[id].as_mut().expect("active layer texture");
        if let Some(filters) = &mut texture.filters {
            let draw = &state.geometry.layers.draws[id];
            let scale = state
                .prepared
                .as_ref()
                .expect("prepared layers")
                .signature
                .scale;
            let (passes, pixels) = filters.record(
                self,
                encoder,
                uploads,
                (draw.effect, draw.pixels.expect("active layer").size, scale),
                &mut layers.filter_pins.current,
            )?;
            state.last_stats.filter_pass_count += passes;
            state.last_stats.add_pass_pixels(pixels);
        }
        Ok(())
    }

    fn prepare_layer_textures(
        &self,
        draws: &[LayerDraw],
        layers: &mut LayerState,
        layer_target: Option<PassTargetKey>,
        (main, scale): (PassTargetKey, f32),
    ) -> Result<(), RenderError> {
        let textures = &mut layers.textures;
        for (index, layer) in draws.iter().enumerate() {
            if layer.pixels.is_none() {
                textures[index] = None;
                continue;
            }
            let layer_target = layer_target.ok_or(RenderError::UnsupportedLayerTarget)?;
            let extent = layer.backing.expect("visible layer backing");
            if textures[index].is_none() {
                let texture = attachment_texture(
                    self,
                    debug_labels::TEXTURE_LAYER_COLOR,
                    layer_target.color_format(),
                    extent,
                    Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING | Usage::COPY_SRC,
                );
                let view = texture.create_view(&debug_labels::view_descriptor(
                    debug_labels::VIEW_LAYER_COLOR,
                ));
                let bind = |view: &wgpu::TextureView| {
                    self.samplers[&TextureSamplerDesc::LINEAR].bind(
                        &self.device,
                        &self.images_layout,
                        view,
                    )
                };
                let coverage = layer.uses_parent_scene().then(|| {
                    let view = attachment_texture(
                        self,
                        debug_labels::TEXTURE_LAYER_COVERAGE,
                        layer_target.color_format(),
                        extent,
                        Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING,
                    )
                    .create_view(&debug_labels::view_descriptor(
                        debug_labels::VIEW_LAYER_COVERAGE,
                    ));
                    let seed = attachment_texture(
                        self,
                        debug_labels::TEXTURE_LAYER_UNDERLAY,
                        layer_target.color_format(),
                        extent,
                        Usage::COPY_DST | Usage::TEXTURE_BINDING,
                    )
                    .create_view(&debug_labels::view_descriptor(
                        debug_labels::VIEW_LAYER_UNDERLAY,
                    ));
                    LayerCoverage {
                        binding: bind(&view),
                        view,
                        seed,
                    }
                });
                let filters = layer.effect.is_spatial().then(|| {
                    Box::new(LayerFilters::new(
                        self,
                        &view,
                        coverage.as_ref().map(|mask| (&mask.view, &mask.seed)),
                        LayerFilterKey::new(layer.effect, scale, layer.uses_parent_scene()),
                    ))
                });
                let output = filters.as_ref().map_or(&view, |filters| filters.view());
                let destination = layer.blend_mode.reads_destination().then(|| {
                    let format = if layer.parent == 0 {
                        main.color_format()
                    } else {
                        layer_target.color_format()
                    };
                    attachment_texture(
                        self,
                        debug_labels::TEXTURE_LAYER_DESTINATION,
                        format,
                        extent,
                        Usage::COPY_DST | Usage::TEXTURE_BINDING,
                    )
                    .create_view(&debug_labels::view_descriptor(
                        debug_labels::VIEW_LAYER_DESTINATION,
                    ))
                });
                let binding = if let Some(destination) = &destination {
                    self.scene_mask_binding(output, destination)
                } else if let Some(mask) = coverage.as_ref().filter(|_| layer.composites_scene()) {
                    self.scene_layer_binding([output, &mask.view, &mask.seed])
                } else {
                    bind(output)
                };
                let coverage_source = destination.as_ref().map(|_| bind(output));
                textures[index] = Some(LayerTexture {
                    view,
                    binding,
                    coverage_source,
                    destination,
                    filters,
                    coverage,
                    scene_mask_binding: None,
                    scene_mask_parent: None,
                });
            }
            if let Some(parent) = scene_mask_parent(layer, draws)
                && textures[index]
                    .as_ref()
                    .expect("allocated mask layer")
                    .scene_mask_binding
                    .is_none()
            {
                let binding = {
                    let texture = textures[index].as_ref().expect("allocated mask layer");
                    let mask_view = texture
                        .filters
                        .as_ref()
                        .map_or(&texture.view, |filters| filters.view());
                    let parent = textures[parent]
                        .as_ref()
                        .expect("allocated scene parent layer")
                        .coverage
                        .as_ref()
                        .expect("scene parent coverage");
                    if layer.blend_mode == BlendMode::SrcIn {
                        self.scene_src_in_binding([
                            mask_view,
                            &parent.view,
                            &parent.seed,
                            texture.destination.as_ref().expect("source-in destination"),
                        ])
                    } else {
                        self.scene_mask_binding(mask_view, &parent.seed)
                    }
                };
                let slot = textures[index].as_mut().expect("allocated mask layer");
                slot.scene_mask_binding = Some(binding);
                slot.scene_mask_parent = Some(parent);
            }
        }
        Ok(())
    }

    fn for_each_layer_pass(
        &self,
        state: &mut UiPassState,
        mut record: impl FnMut(
            &mut UiPassState,
            usize,
            RecordTarget,
            Range<usize>,
        ) -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        let Some(layers) = &state.layers else {
            return Ok(());
        };
        let scale = state
            .prepared
            .as_ref()
            .expect("prepared layers")
            .signature
            .scale;
        let layer_target = self.isolated_layer_target();
        for index in (0..layers.textures.len()).rev() {
            let layer = &state.geometry.layers.draws[index];
            let Some(pixels) = layer.pixels else {
                continue;
            };
            if !layer.requires_capture {
                let layer_target = layer_target.ok_or(RenderError::UnsupportedLayerTarget)?;
                record(
                    state,
                    index,
                    RecordTarget::layer(layer_target, pixels, scale),
                    layer.batches.clone(),
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn next_batch(&self, state: &UiPassState, index: usize) -> usize {
        match state.resources[index] {
            BatchResources::Layer(id) => state.geometry.layers.draws[id].batches.end,
            _ => index + 1,
        }
    }

    pub(super) fn record_captures(
        &self,
        state: &mut UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        mut scope: LayerPass,
        parents: &mut Vec<(LayerPass, usize)>,
        (uploads, mut slots): (&mut CaptureUploads<'_>, Option<&mut CaptureSlots<'_>>),
    ) -> Result<(), RenderError> {
        let frame = state.prepared.as_ref().expect("prepared layers");
        let scale = frame.signature.scale;
        let max_dimension = frame.max_texture_dimension;
        loop {
            if scope.cursor >= scope.end {
                let Some((parent, id)) = parents.pop() else {
                    break;
                };
                let end = scope.end;
                let mut group;
                let encoder = if let Some(label) = state
                    .geometry
                    .labels
                    .as_ref()
                    .and_then(|labels| labels.layers.label(id as u32))
                {
                    group = EncoderDebugGroup::new(encoder, label);
                    &mut *group
                } else {
                    &mut *encoder
                };
                self.record_scope_prefix(state, encoder, &mut scope, end, &mut slots)?;
                self.record_scene_coverage(state, encoder, &mut scope, id, end)?;
                self.filter_layer(state, encoder, uploads, id)?;
                scope = parent;
                continue;
            }
            let index = scope.cursor;
            scope.cursor = self.next_batch(state, index);
            match state.resources[index] {
                BatchResources::Backdrop(id) => {
                    self.record_scope_prefix(state, encoder, &mut scope, index, &mut slots)?;
                    let (size, filters, filter_pixels) = state
                        .backdrop
                        .as_mut()
                        .ok_or(RenderError::LayersNotPrepared)?
                        .capture(
                            self,
                            encoder,
                            (scope.view().texture(), uploads),
                            id,
                            (
                                state.geometry.backdrops[id],
                                state
                                    .geometry
                                    .labels
                                    .as_ref()
                                    .and_then(|labels| labels.backdrops.label(id as u32)),
                            ),
                            (scope.target, scale, max_dimension),
                        )?;
                    state.last_stats.backdrop_copy(scope.view().texture(), size);
                    state.last_stats.filter_pass_count += filters;
                    state.last_stats.add_pass_pixels(filter_pixels);
                }
                BatchResources::Layer(id) => {
                    let layer = &state.geometry.layers.draws[id];
                    let Some(pixels) = layer.pixels else { continue };
                    let requires_capture = layer.requires_capture;
                    let blend_mode = layer.blend_mode;
                    if blend_mode.reads_destination() {
                        self.record_scope_prefix(state, encoder, &mut scope, index, &mut slots)?;
                        // A preceding SrcIn in this prefix still samples the previous coverage.
                        if blend_mode == BlendMode::SrcIn
                            && scope.target.scene_underlay
                            && let Some((_, parent)) = parents.last()
                        {
                            self.record_scene_coverage(state, encoder, &mut scope, *parent, index)?;
                        }
                        let view = state.layers.as_ref().expect("layer state").textures[id]
                            .as_ref()
                            .and_then(|texture| texture.destination.as_ref())
                            .expect("allocated destination snapshot");
                        if let Some(overlap) = pixels.intersection(scope.target.pixels) {
                            let mut source = scope.view().texture().as_image_copy();
                            [source.origin.x, source.origin.y] =
                                scope.target.pixels.offset_of(overlap);
                            let mut destination = view.texture().as_image_copy();
                            [destination.origin.x, destination.origin.y] =
                                pixels.offset_of(overlap);
                            encoder.copy_texture_to_texture(
                                source,
                                destination,
                                attachment_extent(overlap.size),
                            );
                            state
                                .last_stats
                                .backdrop_copy(scope.view().texture(), overlap.size);
                        }
                    }
                    if !requires_capture {
                        continue;
                    }
                    let layer = &state.geometry.layers.draws[id];
                    let texture = state.layers.as_ref().expect("isolated layers").textures[id]
                        .as_ref()
                        .expect("allocated layer");
                    let mut child = LayerPass::new(
                        RecordTarget::layer(
                            self.isolated_layer_target()
                                .ok_or(RenderError::UnsupportedLayerTarget)?,
                            pixels,
                            scale,
                        ),
                        Some(texture.view.clone()),
                        LoadOp::Clear(Color::TRANSPARENT),
                        layer.batches.clone(),
                    );
                    if texture.coverage.is_some() {
                        self.record_scope_prefix(state, encoder, &mut scope, index, &mut slots)?;
                        let mask = state.layers.as_ref().expect("isolated layers").textures[id]
                            .as_ref()
                            .and_then(|texture| texture.coverage.as_ref())
                            .expect("scene-backed layer coverage");
                        state.backdrop.as_mut().expect("backdrop state").seed(
                            self,
                            encoder,
                            (id, uploads),
                            &scope,
                            &child,
                        )?;
                        encoder.insert_debug_marker(debug_labels::MARKER_BACKDROP_CAPTURE);
                        encoder.copy_texture_to_texture(
                            child.view().texture().as_image_copy(),
                            mask.seed.texture().as_image_copy(),
                            attachment_extent(pixels.size),
                        );
                        state
                            .last_stats
                            .backdrop_copy(child.view().texture(), pixels.size);
                        state.last_stats.layer_pass_count += 1;
                        state.last_stats.add_pass_pixels(child.target.pass_pixels());
                        child.load = LoadOp::Load;
                        child.target.scene_underlay = true;
                    }
                    parents.push((scope, id));
                    scope = child;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Completes the group coverage up to a destination read, or through the last draw.
    fn record_scene_coverage(
        &self,
        state: &mut UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        scope: &mut LayerPass,
        id: usize,
        end: usize,
    ) -> Result<(), RenderError> {
        let Some(mask) = state.layers.as_ref().expect("isolated layers").textures[id]
            .as_ref()
            .and_then(|texture| texture.coverage.as_ref())
        else {
            return Ok(());
        };
        self.record_capture_pass(
            state,
            encoder,
            &mask.view,
            (
                RecordTarget {
                    coverage_only: true,
                    scene_underlay: false,
                    ..scope.target
                },
                scope.coverage_load,
            ),
            scope.coverage_start..end,
            None,
        )?;
        scope.coverage_start = end;
        scope.coverage_load = LoadOp::Load;
        state.last_stats.layer_pass_count += 1;
        state.last_stats.add_pass_pixels(scope.target.pass_pixels());
        Ok(())
    }

    fn record_scope_prefix(
        &self,
        state: &mut UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        scope: &mut LayerPass,
        end: usize,
        slots: &mut Option<&mut CaptureSlots<'_>>,
    ) -> Result<(), RenderError> {
        self.record_capture_pass(
            state,
            encoder,
            scope.view(),
            (scope.target, scope.load),
            scope.start..end,
            if scope.target.is_layer {
                None
            } else {
                slots.as_deref_mut()
            },
        )?;
        state.last_stats.layer_pass_count += 1;
        state.last_stats.add_pass_pixels(scope.target.pass_pixels());
        scope.start = end;
        scope.load = LoadOp::Load;
        Ok(())
    }

    fn record_capture_pass(
        &self,
        state: &UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        (target, load): (RecordTarget, LoadOp<Color>),
        batches: Range<usize>,
        slots: Option<&mut CaptureSlots<'_>>,
    ) -> Result<(), RenderError> {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(debug_labels::PASS_LAYER_PREPASS),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        let [width, height] = target.pixels.size;
        pass.set_viewport(0.0, 0.0, width as f32, height as f32, 0.0, 1.0);
        let [x, y, width, height] = target.scissor;
        pass.set_scissor_rect(x, y, width, height);
        let mut recording =
            UiRenderPass::new(&mut pass, target.pixels.size).with_scissor(target.scissor);
        if let Some(callback) = slots {
            self.record_batches_with_slots(
                state,
                &mut recording,
                (target, None),
                batches,
                Some(&mut |call, pass| callback(call, pass)),
            )
        } else {
            self.record_batches_with_slots(state, &mut recording, (target, None), batches, None)
        }
    }
}

#[derive(Debug)]
pub(super) struct LayerPass {
    pub(super) target: RecordTarget,
    // A root that only visits self-contained layer captures has no attachment of its own.
    view: Option<wgpu::TextureView>,
    load: LoadOp<Color>,
    start: usize,
    coverage_start: usize,
    coverage_load: LoadOp<Color>,
    cursor: usize,
    end: usize,
}

impl LayerPass {
    pub(super) fn new(
        target: RecordTarget,
        view: Option<wgpu::TextureView>,
        load: LoadOp<Color>,
        batches: Range<usize>,
    ) -> Self {
        Self {
            target,
            view,
            load,
            start: batches.start,
            coverage_start: batches.start,
            coverage_load: LoadOp::Clear(Color::TRANSPARENT),
            cursor: batches.start,
            end: batches.end,
        }
    }

    pub(super) fn view(&self) -> &wgpu::TextureView {
        self.view
            .as_ref()
            .expect("scene reader requires an attachment")
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod prepass_tests;

pub(crate) fn bucket_extent(
    [width, height]: [u32; 2],
    previous: Option<wgpu::Extent3d>,
    limit: u32,
) -> wgpu::Extent3d {
    let bucket = |side: u32, current: u32| {
        let next = side.checked_next_power_of_two().unwrap_or(limit).min(limit);
        // Keep a larger bucket across small changes at the boundary.
        if current >= next && current <= limit && current < next.saturating_mul(4) {
            current
        } else {
            next
        }
    };
    attachment_extent([
        bucket(width, previous.map_or(0, |size| size.width)),
        bucket(height, previous.map_or(0, |size| size.height)),
    ])
}

pub(super) fn attachment_extent([width, height]: [u32; 2]) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

pub(super) fn texture_bytes(texture: &wgpu::Texture) -> u64 {
    u64::from(texture.width())
        * u64::from(texture.height())
        * u64::from(texture.format().block_copy_size(None).unwrap_or(0))
}

pub(super) fn attachment_texture(
    renderer: &WgpuUiRenderer,
    label: &'static str,
    format: wgpu::TextureFormat,
    size: wgpu::Extent3d,
    usage: Usage,
) -> wgpu::Texture {
    renderer.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}
