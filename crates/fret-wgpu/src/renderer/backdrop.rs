//! Paint-order backdrop captures and a linear, separable blur using the external texture shader.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use bytemuck::{Pod, Zeroable};
use fret_render::{BlendMode, LayerBlur, LayerEffect, MaterialId};
use rustc_hash::FxHashMap;
use wgpu::{LoadOp, TextureUsages as Usage};

use super::admission::AttachmentBudget;
use super::layers::{
    LayerPass, PixelRegion, RecordTarget, attachment_extent, attachment_texture, texture_bytes,
};
use super::pipeline::{
    LayerBlendPipelines, RenderPipelineSpec, UsedPipelines, color_matrix_constants,
};
use super::record::{CaptureSlots, screen_projection};
use super::{
    BackdropSampling, BatchResources, Bounds, Draw, DrawPipeline, Geometry, Material,
    PassTargetKey, PreparedOp, RenderError, ResourceRevisions, TextureSamplerDesc, UiPassState,
    WgpuUiRenderer, bucket_extent,
};
use crate::StagingRing;
use crate::debug_labels::{self, EncoderDebugGroup};

const FILTER_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub(super) const ROOT_CAPTURE_USAGE: Usage = Usage::RENDER_ATTACHMENT
    .union(Usage::COPY_SRC)
    .union(Usage::COPY_DST)
    .union(Usage::TEXTURE_BINDING);

/// The background below the first UI command, in the destination texture format.
/// It must match the initial contents of the destination supplied to the main UI pass.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum BackdropSource<'a> {
    /// The color used to clear the destination attachment.
    Clear(wgpu::Color),
    /// Resolved scene color in a single-sampled 2D texture with `COPY_SRC`.
    /// Its extent and stored color encoding must match the destination attachment. The
    /// underlying texture format can differ by an sRGB suffix when rendering through a view.
    Copy(&'a wgpu::Texture),
}

impl PassTargetKey {
    /// The single-sample, depthless target used for root backdrop prefix replay.
    pub fn backdrop_prefix(self) -> Self {
        Self::new(self.color_format()).with_cull_mode(self.cull_mode())
    }
}

pub(super) struct CaptureUploads<'a> {
    pub(super) queue: Option<wgpu::Queue>,
    pub(super) ring: Option<&'a mut StagingRing>,
}

impl CaptureUploads<'_> {
    fn write(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        buffer: &wgpu::Buffer,
        bytes: &[u8],
    ) -> Result<bool, RenderError> {
        if let Some(ring) = &mut self.ring {
            ring.copy_buffer(encoder, buffer, 0, bytes)?;
            Ok(true)
        } else if let Some(queue) = &self.queue {
            queue.write_buffer(buffer, 0, bytes);
            Ok(false)
        } else {
            Err(RenderError::RingUploadRequired)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BackdropDrawKind {
    BuiltinBlur,
    CustomMaterial { blurred: bool },
}

#[derive(Debug, Clone, Copy)]
pub(super) struct BackdropDraw {
    pub(super) sample_bounds: Bounds,
    pub(super) scope: u32,
    pub(super) kind: BackdropDrawKind,
    sigma: f32,
    reductions: u32,
    saturation: f32,
}

impl BackdropDraw {
    pub(super) fn new(bounds: Bounds, radius: f32, scale: f32, saturation: f32) -> Self {
        let mut sigma = (0.5 * radius * scale).clamp(0.35, 256.0);
        let mut reductions = 0;
        while sigma > 4.0 {
            reductions += 1;
            sigma *= 0.5;
        }
        let padding = (3.0 * sigma.ceil() + 2.0) * (1 << reductions) as f32 / scale;
        Self {
            scope: 0,
            kind: BackdropDrawKind::BuiltinBlur,
            sample_bounds: Bounds {
                min: bounds.min.map(|value| value - padding),
                max: bounds.max.map(|value| value + padding),
            },
            sigma,
            reductions,
            saturation: if saturation.is_finite() {
                saturation.max(0.0)
            } else {
                1.0
            },
        }
    }

    pub(super) fn for_material(
        visible_padded: Bounds,
        sampling: BackdropSampling,
        scale: f32,
    ) -> Self {
        let (blurred, sigma, reductions, saturation, extra_padding) = match sampling.sanitized() {
            BackdropSampling::Raw { padding } => (false, 0.0, 0, 1.0, padding),
            BackdropSampling::Blurred {
                radius,
                saturation,
                padding,
            } if radius > 0.0 => {
                let mut sigma = (0.5 * radius * scale).clamp(0.35, 256.0);
                let mut reductions = 0;
                while sigma > 4.0 {
                    reductions += 1;
                    sigma *= 0.5;
                }
                let blur_padding = (3.0 * sigma.ceil() + 2.0) * (1 << reductions) as f32 / scale;
                (
                    true,
                    sigma,
                    reductions,
                    saturation,
                    blur_padding.max(padding),
                )
            }
            BackdropSampling::Blurred {
                saturation,
                padding,
                ..
            } => (false, 0.0, 0, saturation, padding),
            BackdropSampling::None => unreachable!("inactive backdrop sampling"),
        };
        Self {
            scope: 0,
            kind: BackdropDrawKind::CustomMaterial { blurred },
            sample_bounds: Bounds {
                min: visible_padded.min.map(|value| value - extra_padding),
                max: visible_padded.max.map(|value| value + extra_padding),
            },
            sigma,
            reductions,
            saturation,
        }
    }

    pub(super) const fn has_blur(self) -> bool {
        match self.kind {
            BackdropDrawKind::BuiltinBlur => true,
            BackdropDrawKind::CustomMaterial { blurred } => blurred,
        }
    }

    fn capture(self, target: RecordTarget, scale: f32) -> CaptureKey {
        CaptureKey {
            region: self.capture_region(target.pixels, scale),
            format: target.key.color_format(),
            decode_srgb: target.encoding() == 2,
            white: target.white_scale(),
            kind: self.kind,
            sigma: self.sigma,
            reductions: self.reductions,
            saturation: self.saturation,
        }
    }

    fn capture_region(self, pixels: PixelRegion, scale: f32) -> PixelRegion {
        let stride = 1 << self.reductions;
        let PixelRegion { origin, size } = pixels;
        let offset = std::array::from_fn(|i| {
            let min = (self.sample_bounds.min[i] * scale).floor() as i64;
            min.saturating_sub(min.rem_euclid(stride))
                .saturating_sub(origin[i])
                .clamp(0, i64::from(size[i] - 1))
        });
        let size = std::array::from_fn(|i| {
            let max = (self.sample_bounds.max[i] * scale).ceil() as i64;
            (max.saturating_sub(origin[i])
                .clamp(offset[i] + 1, i64::from(size[i]))
                - offset[i]) as u32
        });
        PixelRegion {
            origin: offset,
            size,
        }
    }

    pub(super) fn reserve(
        self,
        budget: &mut AttachmentBudget,
        retained: Option<&BackdropState>,
        id: usize,
        pixels: PixelRegion,
        scale: f32,
    ) -> Result<(), RenderError> {
        let size = self.capture_region(pixels, scale).size;
        super::GpuAdmissionResource::AttachmentDimension
            .check(u64::from(size[0].max(size[1])), budget.max_dimension)?;
        let mut extent = capture_extent(size, retained, id, budget.max_dimension);
        budget.reserve([extent.width, extent.height], 1)?;
        if self.has_blur() {
            for _ in 0..self.reductions {
                extent = reduced_extent(extent);
                budget.reserve([extent.width, extent.height], 1)?;
            }
            budget.reserve([extent.width, extent.height], 2)?;
        }
        Ok(())
    }

    pub(super) fn filter_work(
        self,
        pixels: PixelRegion,
        scale: f32,
        composite_samples: u64,
        (retained, id, limit): (Option<&BackdropState>, usize, u32),
    ) -> (u64, u64) {
        let mut size = self.capture_region(pixels, scale).size;
        let area = |[width, height]: [u32; 2]| u64::from(width) * u64::from(height);
        if !self.has_blur() {
            return (0, area(size).saturating_mul(2 + composite_samples));
        }
        let mut backing = capture_extent(size, retained, id, limit);
        let mut work = area(size).saturating_mul(2 + 2 * composite_samples);
        for _ in 0..self.reductions {
            size = size.map(|side| side.div_ceil(2));
            backing = reduced_extent(backing);
            work = work.saturating_add(area([backing.width, backing.height]) + area(size) * 5);
        }
        let reads_writes = 2 * (3.0 * self.sigma).ceil() as u64 + 2;
        work = work.saturating_add(
            2 * (area([backing.width, backing.height]) + area(size) * reads_writes),
        );
        (u64::from(self.reductions) + 2, work)
    }
}

fn capture_extent(
    size: [u32; 2],
    retained: Option<&BackdropState>,
    id: usize,
    limit: u32,
) -> wgpu::Extent3d {
    let previous = retained
        .and_then(|state| state.captures.get(id))
        .and_then(Option::as_ref)
        .map(|capture| capture.sharp.size());
    bucket_extent(size, previous, limit)
}

fn reduced_extent(mut extent: wgpu::Extent3d) -> wgpu::Extent3d {
    extent.width = extent.width.div_ceil(2);
    extent.height = extent.height.div_ceil(2);
    extent
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
struct FilterParams {
    offset: [f32; 2],
    step: [f32; 2],
    flags: u32,
    white: f32,
    sigma: f32,
    saturation: f32,
    extent: [u32; 2],
    padding: [u32; 2],
    tint: [f32; 4],
}

impl Default for FilterParams {
    fn default() -> Self {
        Self {
            white: 1.0,
            saturation: 1.0,
            ..Self::zeroed()
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
struct MaterialBackdropParams {
    origin_px: [f32; 2],
    extent_px: [f32; 2],
    blurred_scale: [f32; 2],
    blurred_extent_px: [f32; 2],
    flags: u32,
    white_scale: f32,
    saturation: f32,
    reserved: u32,
}

const _: () = assert!(size_of::<MaterialBackdropParams>() == 48);

pub(super) fn backdrop_material_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let texture = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(debug_labels::BIND_GROUP_LAYOUT_BACKDROP_MATERIAL),
        entries: &[
            texture(0),
            texture(1),
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(
                        size_of::<MaterialBackdropParams>() as u64
                    ),
                },
                count: None,
            },
        ],
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct CaptureKey {
    region: PixelRegion,
    format: wgpu::TextureFormat,
    decode_srgb: bool,
    white: f32,
    kind: BackdropDrawKind,
    sigma: f32,
    reductions: u32,
    saturation: f32,
}

impl CaptureKey {
    const fn has_blur(self) -> bool {
        match self.kind {
            BackdropDrawKind::BuiltinBlur => true,
            BackdropDrawKind::CustomMaterial { blurred } => blurred,
        }
    }

    const fn is_material(self) -> bool {
        matches!(self.kind, BackdropDrawKind::CustomMaterial { .. })
    }
}

#[derive(Debug)]
pub(super) struct MaterialBackdropBinding {
    pub(super) group: wgpu::BindGroup,
    pub(super) pin: Arc<()>,
    uniform: wgpu::Buffer,
    params: MaterialBackdropParams,
    valid: bool,
    pending: bool,
}

#[derive(Debug)]
struct MaterialBackdropBindings {
    sharp: wgpu::TextureView,
    blurred: wgpu::TextureView,
    slots: Vec<MaterialBackdropBinding>,
    current: usize,
}

impl MaterialBackdropBindings {
    fn new(sharp: &wgpu::TextureView, blurred: &wgpu::TextureView) -> Self {
        Self {
            sharp: sharp.clone(),
            blurred: blurred.clone(),
            slots: Vec::new(),
            current: 0,
        }
    }

    fn current(&self) -> &MaterialBackdropBinding {
        &self.slots[self.current]
    }

    fn update(
        &mut self,
        renderer: &WgpuUiRenderer,
        (encoder, uploads): (&mut wgpu::CommandEncoder, &mut CaptureUploads<'_>),
        params: MaterialBackdropParams,
    ) -> Result<&MaterialBackdropBinding, RenderError> {
        self.current = if let Some(index) = self
            .slots
            .iter()
            .position(|slot| slot.valid && slot.params == params)
        {
            index
        } else {
            let index = if let Some(index) = self
                .slots
                .iter()
                .position(|slot| Arc::strong_count(&slot.pin) == 1)
            {
                index
            } else {
                self.slots.push(renderer.material_backdrop_binding(
                    &self.sharp,
                    &self.blurred,
                    params,
                ));
                self.slots.len() - 1
            };
            let slot = &mut self.slots[index];
            slot.valid = false;
            slot.pending = uploads.write(encoder, &slot.uniform, bytemuck::bytes_of(&params))?;
            slot.params = params;
            slot.valid = true;
            index
        };
        Ok(self.current())
    }

    fn resolve_uploads(&mut self, submitted: bool) {
        for slot in &mut self.slots {
            if std::mem::take(&mut slot.pending) {
                slot.valid = submitted;
            }
        }
    }
}

#[derive(Debug)]
enum CaptureBinding {
    Builtin(FilterBindings),
    Material(MaterialBackdropBindings),
}

impl CaptureBinding {
    fn resolve_uploads(&mut self, submitted: bool) {
        match self {
            Self::Builtin(bindings) => bindings.resolve_uploads(submitted),
            Self::Material(bindings) => bindings.resolve_uploads(submitted),
        }
    }

    const fn is_material(&self) -> bool {
        matches!(self, Self::Material(_))
    }
}

#[derive(Debug)]
pub(super) struct FilterBinding {
    pub(super) group: wgpu::BindGroup,
    pub(super) pin: Arc<()>,
    uniform: wgpu::Buffer,
    params: FilterParams,
    valid: bool,
    pending: bool,
}

#[derive(Debug)]
struct FilterBindings {
    source: wgpu::TextureView,
    filtered: wgpu::TextureView,
    slots: Vec<FilterBinding>,
    current: usize,
}

impl FilterBindings {
    fn new(source: &wgpu::TextureView, filtered: &wgpu::TextureView) -> Self {
        Self {
            source: source.clone(),
            filtered: filtered.clone(),
            slots: Vec::new(),
            current: 0,
        }
    }

    fn current(&self) -> &FilterBinding {
        &self.slots[self.current]
    }

    fn update(
        &mut self,
        renderer: &WgpuUiRenderer,
        (encoder, uploads): (&mut wgpu::CommandEncoder, &mut CaptureUploads<'_>),
        params: FilterParams,
    ) -> Result<&FilterBinding, RenderError> {
        self.current = if let Some(index) = self
            .slots
            .iter()
            .position(|slot| slot.valid && slot.params == params)
        {
            index
        } else {
            // Queue writes precede the submitted commands. Recorded draws keep their slots
            // pinned until completion, and draws with identical parameters can share a slot.
            let index = if let Some(index) = self
                .slots
                .iter()
                .position(|slot| Arc::strong_count(&slot.pin) == 1)
            {
                index
            } else {
                self.slots
                    .push(renderer.filter_binding(&self.source, &self.filtered, params));
                self.slots.len() - 1
            };
            let slot = &mut self.slots[index];
            slot.valid = false;
            slot.pending = uploads.write(encoder, &slot.uniform, bytemuck::bytes_of(&params))?;
            slot.params = params;
            slot.valid = true;
            index
        };
        Ok(self.current())
    }

    fn resolve_uploads(&mut self, submitted: bool) {
        for slot in &mut self.slots {
            if std::mem::take(&mut slot.pending) {
                slot.valid = submitted;
            }
        }
    }
}

#[derive(Debug)]
struct FilterPass {
    view: wgpu::TextureView,
    bindings: FilterBindings,
}

#[derive(Debug)]
struct GaussianPasses(Vec<FilterPass>);

impl GaussianPasses {
    fn new(
        renderer: &WgpuUiRenderer,
        source: &wgpu::TextureView,
        mut extent: wgpu::Extent3d,
        format: wgpu::TextureFormat,
        reductions: u32,
    ) -> Self {
        let mut passes: Vec<FilterPass> = Vec::with_capacity(reductions as usize + 2);
        for index in 0..reductions + 2 {
            if index < reductions {
                extent = reduced_extent(extent);
            }
            let input = passes.last().map_or(source, |pass| &pass.view);
            passes.push(FilterPass {
                view: filter_view(renderer, extent, format),
                bindings: FilterBindings::new(input, input),
            });
        }
        Self(passes)
    }

    fn view(&self) -> &wgpu::TextureView {
        &self.0.last().expect("vertical Gaussian pass").view
    }

    fn record(
        &mut self,
        renderer: &WgpuUiRenderer,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut CaptureUploads<'_>,
        reductions: u32,
        mut params: FilterParams,
        pins: &mut Vec<Arc<()>>,
    ) -> Result<u64, RenderError> {
        let pipelines = renderer
            .backdrop_pipelines
            .as_ref()
            .expect("filter pipelines")
            .for_format(self.view().texture().format());
        // SDR quantizes RGB and alpha independently. It cannot represent HDR
        // highlights, so avoid interpreting rounding at low alpha as emission.
        if self.view().texture().format().has_srgb_suffix() {
            params.flags |= 16;
        }
        let mut filter_pixels = 0_u64;
        for (index, pass) in self.0.iter_mut().enumerate() {
            params.step = if index == reductions as usize + 1 {
                [0.0, 1.0]
            } else {
                [1.0, 0.0]
            };
            let binding = pass.bindings.update(renderer, (encoder, uploads), params)?;
            // Only the original capture can contain software-encoded sRGB.
            params.flags &= !1;
            let pipeline = if index < reductions as usize {
                params.extent = params.extent.map(|side| side.div_ceil(2));
                pipelines.reduce.get().expect("prepared reduce pipeline")
            } else {
                pipelines
                    .gaussian
                    .get()
                    .expect("prepared gaussian pipeline")
            };
            record_filter(encoder, pipeline, &pass.view, binding, params.extent, pins);
            filter_pixels = filter_pixels.saturating_add(super::pixel_area(params.extent));
        }
        Ok(filter_pixels)
    }

    fn resolve_uploads(&mut self, submitted: bool) {
        for pass in &mut self.0 {
            pass.bindings.resolve_uploads(submitted);
        }
    }

    fn attachment_bytes(&self) -> u64 {
        self.0
            .iter()
            .map(|pass| texture_bytes(pass.view.texture()))
            .sum()
    }
}

fn filter_view(
    renderer: &WgpuUiRenderer,
    extent: wgpu::Extent3d,
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    attachment_texture(
        renderer,
        debug_labels::TEXTURE_BACKDROP_FILTER,
        format,
        extent,
        Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING,
    )
    .create_view(&debug_labels::view_descriptor(
        debug_labels::VIEW_BACKDROP_FILTER,
    ))
}

#[derive(Debug)]
struct Capture {
    sharp: wgpu::Texture,
    passes: Option<GaussianPasses>,
    binding: CaptureBinding,
}

impl Capture {
    fn new(
        renderer: &WgpuUiRenderer,
        key: CaptureKey,
        extent: wgpu::Extent3d,
        format: wgpu::TextureFormat,
    ) -> Self {
        let sharp = attachment_texture(
            renderer,
            debug_labels::TEXTURE_BACKDROP_SNAPSHOT,
            key.format,
            extent,
            Usage::COPY_DST | Usage::TEXTURE_BINDING,
        );
        let sharp_view = sharp.create_view(&debug_labels::view_descriptor(
            debug_labels::VIEW_BACKDROP_SNAPSHOT,
        ));
        let passes = key
            .has_blur()
            .then(|| GaussianPasses::new(renderer, &sharp_view, extent, format, key.reductions));
        let blurred_view = passes.as_ref().map_or(&sharp_view, GaussianPasses::view);
        let binding = if key.is_material() {
            CaptureBinding::Material(MaterialBackdropBindings::new(&sharp_view, blurred_view))
        } else {
            CaptureBinding::Builtin(FilterBindings::new(&sharp_view, blurred_view))
        };
        Self {
            sharp,
            passes,
            binding,
        }
    }

    fn record(
        &mut self,
        renderer: &WgpuUiRenderer,
        encoder: &mut wgpu::CommandEncoder,
        (source, uploads): (&wgpu::Texture, &mut CaptureUploads<'_>),
        key: CaptureKey,
        pins: &mut Vec<Arc<()>>,
    ) -> Result<(u32, u64), RenderError> {
        let mut copy = source.as_image_copy();
        [copy.origin.x, copy.origin.y] = key.region.origin.map(|value| value as u32);
        encoder.insert_debug_marker(debug_labels::MARKER_BACKDROP_CAPTURE);
        encoder.copy_texture_to_texture(
            copy,
            self.sharp.as_image_copy(),
            attachment_extent(key.region.size),
        );
        let (filter_passes, filter_pixels) = if let Some(passes) = &mut self.passes {
            let pixels = passes.record(
                renderer,
                encoder,
                uploads,
                key.reductions,
                FilterParams {
                    flags: u32::from(key.decode_srgb),
                    white: key.white,
                    sigma: key.sigma,
                    extent: key.region.size,
                    ..FilterParams::default()
                },
                pins,
            )?;
            (key.reductions + 2, pixels)
        } else {
            (0, 0)
        };
        match &mut self.binding {
            CaptureBinding::Builtin(composite) => {
                composite.update(
                    renderer,
                    (encoder, uploads),
                    FilterParams {
                        offset: key.region.origin.map(|value| value as f32),
                        step: [(1 << key.reductions) as f32; 2],
                        flags: u32::from(key.decode_srgb),
                        white: key.white,
                        saturation: key.saturation,
                        extent: key.region.size,
                        ..FilterParams::default()
                    },
                )?;
            }
            CaptureBinding::Material(material) => {
                let has_blurred = self.passes.is_some();
                let extent_px = key.region.size.map(|value| value as f32);
                let (blurred_scale, blurred_extent_px) = if has_blurred {
                    let stride = 1_u32 << key.reductions;
                    (
                        [1.0 / stride as f32; 2],
                        key.region.size.map(|side| side.div_ceil(stride) as f32),
                    )
                } else {
                    ([1.0, 1.0], extent_px)
                };
                material.update(
                    renderer,
                    (encoder, uploads),
                    MaterialBackdropParams {
                        origin_px: key.region.origin.map(|value| value as f32),
                        extent_px,
                        blurred_scale,
                        blurred_extent_px,
                        flags: u32::from(key.decode_srgb) | (u32::from(has_blurred) << 1),
                        white_scale: key.white,
                        saturation: key.saturation,
                        reserved: 0,
                    },
                )?;
            }
        }
        Ok((filter_passes, filter_pixels))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LayerFilterKey {
    foreground: Option<u32>,
    shadow_blur: Option<u32>,
    shadow: bool,
    isolate: bool,
}

impl LayerFilterKey {
    pub(super) fn new(effect: LayerEffect, scale: f32, isolate: bool) -> Self {
        Self {
            foreground: LayerBlur::new(effect.blur, scale).map(LayerBlur::reductions),
            shadow_blur: effect
                .drop_shadow
                .and_then(|shadow| LayerBlur::new(shadow.blur, scale))
                .map(LayerBlur::reductions),
            shadow: effect.drop_shadow.is_some(),
            isolate,
        }
    }

    pub(super) fn reserve(
        self,
        budget: &mut AttachmentBudget,
        mut extent: wgpu::Extent3d,
    ) -> Result<(), RenderError> {
        let size = [extent.width, extent.height];
        budget.reserve(size, u32::from(self.shadow) + u32::from(self.isolate))?;
        for reductions in [self.foreground, self.shadow_blur].into_iter().flatten() {
            extent = attachment_extent(size);
            budget.reserve(size, 1)?;
            for _ in 0..reductions {
                extent = reduced_extent(extent);
                budget.reserve([extent.width, extent.height], 1)?;
            }
            budget.reserve([extent.width, extent.height], 2)?;
        }
        Ok(())
    }

    pub(super) fn work(self, size: [u32; 2], sdr: bool) -> (u64, u64) {
        let area = super::pixel_area(size);
        let copies = u64::from(self.shadow) + u64::from(self.isolate);
        let mut passes = copies;
        let mut work = 7 * copies * area;
        for reductions in [self.foreground, self.shadow_blur].into_iter().flatten() {
            let mut filtered = size;
            passes += u64::from(reductions) + 3;
            // A reduced SDR filter resolves with eight Kawase taps plus the write.
            let resolve = if sdr && reductions != 0 { 9 } else { 5 };
            work = work.saturating_add(resolve * area);
            for _ in 0..reductions {
                filtered = filtered.map(|axis| axis.div_ceil(2));
                work = work.saturating_add(6 * super::pixel_area(filtered));
            }
            // Radius is at most twelve texels after the reduction chain.
            work = work.saturating_add(54 * super::pixel_area(filtered));
        }
        (passes, work)
    }
}

#[derive(Debug)]
struct LayerGaussian {
    gaussian: GaussianPasses,
    resolve: FilterPass,
}

impl LayerGaussian {
    fn new(
        renderer: &WgpuUiRenderer,
        source: &wgpu::TextureView,
        extent: wgpu::Extent3d,
        reductions: u32,
    ) -> Self {
        let gaussian = GaussianPasses::new(
            renderer,
            source,
            extent,
            source.texture().format(),
            reductions,
        );
        let resolve = FilterPass {
            view: filter_view(renderer, extent, source.texture().format()),
            bindings: FilterBindings::new(gaussian.view(), gaussian.view()),
        };
        Self { gaussian, resolve }
    }

    fn record(
        &mut self,
        renderer: &WgpuUiRenderer,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut CaptureUploads<'_>,
        (plan, size, alpha_only): (LayerBlur, [u32; 2], bool),
        pins: &mut Vec<Arc<()>>,
    ) -> Result<(u32, u64), RenderError> {
        let params = FilterParams {
            flags: 2
                | (u32::from(alpha_only) << 2)
                | (u32::from(
                    plan.reductions() > 0 && self.resolve.view.texture().format().has_srgb_suffix(),
                ) << 3),
            sigma: plan.sigma(),
            extent: size,
            ..FilterParams::default()
        };
        let pixels =
            self.gaussian
                .record(renderer, encoder, uploads, plan.reductions(), params, pins)?;
        let stride = plan.stride();
        let binding = self.resolve.bindings.update(
            renderer,
            (encoder, uploads),
            FilterParams {
                step: [stride as f32, 0.0],
                flags: params.flags & (2 | 8),
                extent: size.map(|side| side.div_ceil(stride)),
                ..FilterParams::default()
            },
        )?;
        let pipelines = renderer
            .backdrop_pipelines
            .as_ref()
            .expect("layer filter pipelines")
            .for_format(self.resolve.view.texture().format());
        record_filter(
            encoder,
            pipelines
                .layer_resolve
                .get()
                .expect("prepared layer_resolve pipeline"),
            &self.resolve.view,
            binding,
            size,
            pins,
        );
        Ok((
            plan.reductions() + 3,
            pixels.saturating_add(super::pixel_area(size)),
        ))
    }
}

#[derive(Debug)]
pub(super) struct LayerFilters {
    isolate: Option<(wgpu::TextureView, wgpu::BindGroup)>,
    foreground: Option<LayerGaussian>,
    shadow_blur: Option<LayerGaussian>,
    shadow: Option<FilterPass>,
}

impl LayerFilters {
    pub(super) fn new(
        renderer: &WgpuUiRenderer,
        source: &wgpu::TextureView,
        scene: Option<(&wgpu::TextureView, &wgpu::TextureView)>,
        key: LayerFilterKey,
    ) -> Self {
        let extent = source.texture().size();
        let isolate = scene.map(|(coverage, seed)| {
            (
                filter_view(renderer, extent, source.texture().format()),
                renderer.scene_layer_binding([source, coverage, seed]),
            )
        });
        let input = isolate.as_ref().map_or(source, |(view, _)| view);
        let foreground = key
            .foreground
            .map(|reductions| LayerGaussian::new(renderer, input, extent, reductions));
        let foreground_view = foreground
            .as_ref()
            .map_or(input, |filter| &filter.resolve.view);
        let shadow_blur = key
            .shadow_blur
            .map(|reductions| LayerGaussian::new(renderer, foreground_view, extent, reductions));
        let shadow = key.shadow.then(|| FilterPass {
            view: filter_view(renderer, extent, source.texture().format()),
            bindings: FilterBindings::new(
                foreground_view,
                shadow_blur
                    .as_ref()
                    .map_or(foreground_view, |filter| &filter.resolve.view),
            ),
        });
        Self {
            isolate,
            foreground,
            shadow_blur,
            shadow,
        }
    }

    pub(super) fn view(&self) -> &wgpu::TextureView {
        if let Some(shadow) = &self.shadow {
            &shadow.view
        } else {
            &self
                .foreground
                .as_ref()
                .expect("spatial layer filter")
                .resolve
                .view
        }
    }

    pub(super) fn attachment_bytes(&self) -> u64 {
        [&self.foreground, &self.shadow_blur]
            .into_iter()
            .flatten()
            .map(|filter| {
                filter.gaussian.attachment_bytes() + texture_bytes(filter.resolve.view.texture())
            })
            .sum::<u64>()
            + self
                .shadow
                .as_ref()
                .map_or(0, |pass| texture_bytes(pass.view.texture()))
            + self
                .isolate
                .as_ref()
                .map_or(0, |(view, _)| texture_bytes(view.texture()))
    }

    pub(super) fn resolve_uploads(&mut self, submitted: bool) {
        for filter in [&mut self.foreground, &mut self.shadow_blur]
            .into_iter()
            .flatten()
        {
            filter.gaussian.resolve_uploads(submitted);
            filter.resolve.bindings.resolve_uploads(submitted);
        }
        if let Some(pass) = &mut self.shadow {
            pass.bindings.resolve_uploads(submitted);
        }
    }

    pub(super) fn record(
        &mut self,
        renderer: &WgpuUiRenderer,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut CaptureUploads<'_>,
        (effect, size, scale): (LayerEffect, [u32; 2], f32),
        pins: &mut Vec<Arc<()>>,
    ) -> Result<(u32, u64), RenderError> {
        let mut passes = 0;
        let mut pixels = 0_u64;
        let area = super::pixel_area(size);
        let pipelines = renderer
            .backdrop_pipelines
            .as_ref()
            .expect("layer filter pipelines")
            .for_format(self.view().texture().format());
        if let Some((view, binding)) = &self.isolate {
            record_filter_pass(
                encoder,
                pipelines
                    .layer_isolate
                    .get()
                    .expect("prepared layer_isolate pipeline"),
                view,
                binding,
                size,
            );
            passes += 1;
            pixels += area;
        }
        for (filter, radius, alpha_only) in [
            (&mut self.foreground, effect.blur, false),
            (
                &mut self.shadow_blur,
                effect.drop_shadow.map_or(0.0, |shadow| shadow.blur),
                true,
            ),
        ] {
            if let Some(filter) = filter {
                let plan = LayerBlur::new(radius, scale).expect("active Gaussian plan");
                let (count, traffic) =
                    filter.record(renderer, encoder, uploads, (plan, size, alpha_only), pins)?;
                passes += count;
                pixels = pixels.saturating_add(traffic);
            }
        }
        if let (Some(pass), Some(shadow)) = (&mut self.shadow, effect.drop_shadow) {
            let binding = pass.bindings.update(
                renderer,
                (encoder, uploads),
                FilterParams {
                    extent: size,
                    offset: shadow.offset.map(|offset| offset * scale),
                    tint: shadow.color.to_array(),
                    ..FilterParams::default()
                },
            )?;
            record_filter(
                encoder,
                pipelines
                    .layer_shadow
                    .get()
                    .expect("prepared layer_shadow pipeline"),
                &pass.view,
                binding,
                size,
                pins,
            );
            passes += 1;
            pixels = pixels.saturating_add(area);
        }
        Ok((passes, pixels))
    }
}

#[derive(Debug, Default)]
pub(super) struct FilterPins {
    pub(super) current: Vec<Arc<()>>,
    recycled: Arc<Mutex<Vec<Arc<()>>>>,
}

impl FilterPins {
    pub(super) fn reuse(&mut self) {
        let mut recycled = self.recycled.lock().unwrap_or_else(PoisonError::into_inner);
        if recycled.capacity() > self.current.capacity() {
            std::mem::swap(&mut *recycled, &mut self.current);
        }
    }

    pub(super) fn retire(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if !self.current.is_empty() {
            let mut pins = std::mem::take(&mut self.current);
            let recycled = Arc::clone(&self.recycled);
            encoder.on_submitted_work_done(move || {
                pins.clear();
                let mut recycled = recycled.lock().unwrap_or_else(PoisonError::into_inner);
                if pins.capacity() > recycled.capacity() {
                    *recycled = pins;
                }
            });
        }
    }
}

#[derive(Debug)]
struct Seed {
    bindings: FilterBindings,
    used: bool,
}

#[derive(Debug, Default)]
pub(super) struct BackdropState {
    reads_root: bool,
    scratch: Option<wgpu::TextureView>,
    prefix_pin: Option<Arc<()>>,
    pub(super) prefix_materials: FxHashMap<usize, Arc<Material>>,
    seeds: FxHashMap<usize, Seed>,
    captures: Vec<Option<Capture>>,
    active_count: usize,
    pins: FilterPins,
    parents: Vec<(LayerPass, usize)>,
    prepared_region: Option<([u32; 2], [u32; 4])>,
}

impl BackdropState {
    pub(super) fn reads_root(&self) -> bool {
        self.reads_root
    }

    pub(super) fn resolve_uploads(&mut self, submitted: bool) {
        for capture in self.captures.iter_mut().flatten() {
            if let Some(passes) = &mut capture.passes {
                passes.resolve_uploads(submitted);
            }
            capture.binding.resolve_uploads(submitted);
        }
        for seed in self.seeds.values_mut() {
            seed.bindings.resolve_uploads(submitted);
        }
    }

    pub(super) fn prepare_prefix(
        &mut self,
        renderer: &mut WgpuUiRenderer,
        geometry: &Geometry,
        resources: &[BatchResources],
        revisions: &mut ResourceRevisions,
        signature: &super::PrepareSignature,
        observer: super::Observer<'_>,
    ) -> Result<Option<(PassTargetKey, UsedPipelines)>, RenderError> {
        let main = signature.target;
        self.prefix_materials.clear();
        // Only root draws before a reader of the root scene replay into this attachment.
        let batches = &geometry.batcher.batches;
        let last_reader = batches.iter().rposition(|batch| {
            batch.key.scope == 0
                && match batch.key.op {
                    PreparedOp::Backdrop(_) | Draw(DrawPipeline::BackdropCustom(..)) => true,
                    PreparedOp::Layer(id) => {
                        let layer = &geometry.layers.draws[id as usize];
                        layer.pixels.is_some() && layer.reads_parent_prefix()
                    }
                    _ => false,
                }
        });
        self.reads_root = last_reader.is_some();
        let key = main.backdrop_prefix();
        let end = last_reader.unwrap_or(0);
        let prefix = batches[..end].iter().enumerate().filter(|(_, batch)| {
            batch.key.scope == 0
                && match batch.key.op {
                    PreparedOp::Layer(id) => geometry.layers.draws[id as usize].pixels.is_some(),
                    _ => true,
                }
        });
        if key == main || prefix.clone().next().is_none() {
            self.prefix_pin = None;
            return Ok(None);
        }
        if let Some(depth) = main.depth_stencil()
            && !super::target::supports_backdrop_depth_stencil(depth)
        {
            return Err(RenderError::UnsupportedBackdropDepthStencil);
        }
        self.prefix_pin = Some(Arc::clone(renderer.pipeline_owners.entry(key).or_default()));
        renderer.pipelines.entry(key).or_default();
        let mut prefix_used = UsedPipelines::default();
        for (index, batch) in prefix {
            if matches!(resources[index], BatchResources::SimpleImage) {
                prefix_used.mark(UsedPipelines::SIMPLE_EXTERNAL);
                #[cfg(target_arch = "wasm32")]
                prefix_used.mark(if matches!(batch.key.op, Draw(DrawPipeline::Sprite(_))) {
                    UsedPipelines::SPRITE
                } else {
                    UsedPipelines::EXTERNAL
                });
                continue;
            }
            match batch.key.op {
                Draw(DrawPipeline::SimpleQuad) => {
                    if !prefix_used.has(UsedPipelines::SIMPLE_QUAD_CLIPPED) {
                        prefix_used.mark(geometry.instances.simple_quad_kind(
                            batch,
                            &geometry.batcher,
                            &geometry.gpu_clips,
                        ));
                    }
                }
                Draw(DrawPipeline::Quad) => {
                    if !prefix_used.has(UsedPipelines::QUAD | UsedPipelines::INDEXED_GRADIENT) {
                        prefix_used.mark(geometry.instances.quad_kind(
                            batch,
                            &geometry.batcher,
                            &geometry.gpu_clips,
                        ));
                    }
                }
                Draw(DrawPipeline::GradientQuad) => {
                    prefix_used.mark(UsedPipelines::INDEXED_GRADIENT)
                }
                Draw(DrawPipeline::Sprite(_)) => prefix_used.mark(UsedPipelines::SPRITE),
                Draw(DrawPipeline::BgImage(_)) => prefix_used.mark(UsedPipelines::BG_IMAGE),
                Draw(DrawPipeline::External(_)) => prefix_used.mark(UsedPipelines::EXTERNAL),
                Draw(DrawPipeline::Glyph(_)) | Draw(DrawPipeline::PrivateGlyph(_)) => {
                    let distance = matches!(
                        resources[index],
                        BatchResources::Glyph { distance: true, .. }
                    );
                    geometry.mark_glyph_pipeline(
                        &mut prefix_used,
                        batch,
                        distance,
                        signature.world_space,
                    );
                }
                PreparedOp::Layer(id) => {
                    let layer = &geometry.layers.draws[id as usize];
                    if !layer.composites_scene() {
                        if layer.blend_mode != BlendMode::SrcOver || layer.is_filtered() {
                            renderer.ensure_layer_blend(
                                key,
                                layer.blend_mode,
                                layer.is_filtered(),
                                observer,
                            );
                        } else {
                            prefix_used.mark(UsedPipelines::EXTERNAL);
                        }
                    }
                }
                Draw(DrawPipeline::MaterialGlyph(_, id)) => {
                    let id = MaterialId(id);
                    let material = renderer.glyph_material(id, key)?;
                    revisions.record_material(id, key, &material);
                    self.prefix_materials.insert(index, material);
                }
                Draw(DrawPipeline::Custom(id) | DrawPipeline::BackdropCustom(id, _)) => {
                    let id = MaterialId(id);
                    let material = renderer
                        .materials
                        .get(&(id, key))
                        .filter(|m| m.distance_pipeline.is_none())
                        .ok_or(RenderError::MissingMaterial(id))?;
                    let original = &renderer.materials[&(id, main)];
                    if original.shader_clipped != material.shader_clipped
                        || original.batchable != material.batchable
                        || original.padding.to_bits() != material.padding.to_bits()
                        || original.backdrop != material.backdrop
                    {
                        return Err(RenderError::IncompatibleBackdropMaterial(id));
                    }
                    let groups = material
                        .extra_groups
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if let Some(missing) = material
                        .extra_layouts
                        .iter()
                        .zip(groups.iter())
                        .position(|(layout, group)| layout.is_some() && group.is_none())
                    {
                        return Err(RenderError::MissingMaterialBindGroup(
                            id,
                            missing as u32 + material.first_user_group(),
                        ));
                    }
                    revisions.record_material(id, key, material);
                    self.prefix_materials.insert(index, Arc::clone(material));
                }
                PreparedOp::Backdrop(_) | PreparedOp::RenderSlot(_) => {}
            }
        }
        Ok(Some((key, prefix_used)))
    }

    pub(super) fn resize(&mut self, slots: usize, active: usize) {
        self.captures.resize_with(slots, || None);
        self.active_count = active;
        self.invalidate();
    }

    pub(super) fn invalidate(&mut self) {
        self.prepared_region = None;
    }

    pub(super) fn validate_root_capture(
        &self,
        renderer: &WgpuUiRenderer,
        target: PassTargetKey,
        size: [u32; 2],
        source: BackdropSource<'_>,
    ) -> Result<(), RenderError> {
        if self.reads_root {
            renderer.validate_backdrop_target(target)?;
            if let BackdropSource::Copy(texture) = source
                && (texture.dimension() != wgpu::TextureDimension::D2
                    || texture.sample_count() != 1
                    || texture.size() != attachment_extent(size)
                    || texture.format().remove_srgb_suffix()
                        != target.color_format().remove_srgb_suffix()
                    || !texture.usage().contains(Usage::COPY_SRC))
            {
                return Err(RenderError::InvalidBackdropSource);
            }
        }
        Ok(())
    }

    pub(super) fn check_prepared_for(
        &self,
        size: [u32; 2],
        scissor: [u32; 4],
    ) -> Result<(), RenderError> {
        match self.prepared_region {
            Some((prepared_size, prepared_scissor)) if prepared_size == size => {
                if prepared_scissor != scissor {
                    return Err(RenderError::BackdropScissorMismatch);
                }
                Ok(())
            }
            _ => Err(RenderError::LayersNotPrepared),
        }
    }

    pub(super) fn count(&self) -> usize {
        self.active_count
    }

    pub(super) fn attachment_bytes(&self) -> u64 {
        self.scratch
            .as_ref()
            .map_or(0, |view| texture_bytes(view.texture()))
            + self
                .captures
                .iter()
                .flatten()
                .map(|capture| {
                    texture_bytes(&capture.sharp)
                        + capture
                            .passes
                            .as_ref()
                            .map_or(0, GaussianPasses::attachment_bytes)
                })
                .sum::<u64>()
    }

    pub(super) fn binding(&self, index: usize) -> &FilterBinding {
        match &self.captures[index]
            .as_ref()
            .expect("prepared backdrop")
            .binding
        {
            CaptureBinding::Builtin(composite) => composite.current(),
            CaptureBinding::Material(_) => unreachable!("expected built-in backdrop binding"),
        }
    }

    pub(super) fn material_binding(&self, index: usize) -> &MaterialBackdropBinding {
        match &self.captures[index]
            .as_ref()
            .expect("prepared backdrop")
            .binding
        {
            CaptureBinding::Material(material) => material.current(),
            CaptureBinding::Builtin(_) => unreachable!("expected material backdrop binding"),
        }
    }

    pub(super) fn capture(
        &mut self,
        renderer: &WgpuUiRenderer,
        encoder: &mut wgpu::CommandEncoder,
        source: (&wgpu::Texture, &mut CaptureUploads<'_>),
        id: usize,
        (draw, label): (BackdropDraw, Option<&str>),
        (target, scale, max_dimension, format): (
            RecordTarget,
            f32,
            u32,
            Option<wgpu::TextureFormat>,
        ),
    ) -> Result<([u32; 2], u32, u64), RenderError> {
        let mut group;
        let encoder = if let Some(label) = label {
            group = EncoderDebugGroup::new(encoder, label);
            &mut *group
        } else {
            encoder
        };
        let key = draw.capture(target, scale);
        let format = format.unwrap_or(FILTER_FORMAT);
        let bucket = capture_extent(key.region.size, Some(self), id, max_dimension);
        let slot = &mut self.captures[id];
        if slot.as_ref().is_none_or(|slot| {
            slot.sharp.format() != key.format
                || slot.sharp.size() != bucket
                || slot.binding.is_material() != key.is_material()
                || match (&slot.passes, key.has_blur()) {
                    (Some(passes), true) => {
                        passes.view().texture().format() != format
                            || passes.0.len() != key.reductions as usize + 2
                    }
                    (None, false) => false,
                    _ => true,
                }
        }) {
            *slot = Some(Capture::new(renderer, key, bucket, format));
        }
        let (filter_passes, filter_pixels) =
            slot.as_mut()
                .ok_or(RenderError::LayersNotPrepared)?
                .record(renderer, encoder, source, key, &mut self.pins.current)?;
        Ok((key.region.size, filter_passes, filter_pixels))
    }

    pub(super) fn seed(
        &mut self,
        renderer: &WgpuUiRenderer,
        encoder: &mut wgpu::CommandEncoder,
        (id, uploads): (usize, &mut CaptureUploads<'_>),
        parent: &LayerPass,
        child: &LayerPass,
    ) -> Result<(), RenderError> {
        let bindings = || FilterBindings::new(parent.view(), parent.view());
        let seed = self.seeds.entry(id).or_insert_with(|| Seed {
            bindings: bindings(),
            used: false,
        });
        if &seed.bindings.source != parent.view() {
            seed.bindings = bindings();
        }
        seed.used = true;
        let binding = seed.bindings.update(
            renderer,
            (encoder, uploads),
            FilterParams {
                offset: std::array::from_fn(|i| {
                    child.target.pixels.origin[i].saturating_sub(parent.target.pixels.origin[i])
                        as f32
                }),
                flags: 2 | u32::from(parent.target.encoding() == 2),
                white: parent.target.white_scale(),
                extent: parent.target.pixels.size,
                ..FilterParams::default()
            },
        )?;
        let pipelines = renderer
            .backdrop_pipelines
            .as_ref()
            .expect("backdrop pipelines");
        record_filter(
            encoder,
            pipelines
                .for_format(child.view().texture().format())
                .seed
                .get()
                .expect("prepared seed pipeline"),
            child.view(),
            binding,
            child.target.pixels.size,
            &mut self.pins.current,
        );
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct BackdropUsage {
    pub(super) builtin_composite: bool,
    pub(super) captures_in_layer: bool,
    pub(super) coverage: bool,
    pub(super) material_coverage: bool,
    pub(super) scene_layers: [bool; 2],
    pub(super) scene_masks: [bool; 6],
    pub(super) filtered_scene_coverage: bool,
}

impl BackdropUsage {
    pub(super) fn needs_pipelines(&self) -> bool {
        self.builtin_composite
            || self.captures_in_layer
            || self.coverage
            || self.material_coverage
            || self.scene_layers.contains(&true)
            || self.scene_masks.contains(&true)
            || self.filtered_scene_coverage
    }
}

#[derive(Default)]
pub(super) struct FilterStages {
    seed: bool,
    reduce: bool,
    gaussian: bool,
    resolve: bool,
    shadow: bool,
    isolate: bool,
}

impl FilterStages {
    #[cfg(all(test, target_os = "windows"))]
    pub(super) const ALL: Self = Self {
        seed: true,
        reduce: true,
        gaussian: true,
        resolve: true,
        shadow: true,
        isolate: true,
    };

    pub(super) fn capture(&mut self, draw: BackdropDraw) {
        if draw.has_blur() {
            self.gaussian = true;
            self.reduce |= draw.reductions > 0;
        }
    }

    pub(super) fn layer(&mut self, effect: LayerEffect, scale: f32, scene: bool) {
        self.seed |= scene;
        if effect.is_spatial() {
            let key = LayerFilterKey::new(effect, scale, scene);
            self.shadow |= key.shadow;
            self.isolate |= key.isolate;
            for reductions in [key.foreground, key.shadow_blur].into_iter().flatten() {
                self.gaussian = true;
                self.reduce |= reductions > 0;
                self.resolve = true;
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct BackdropPipelines {
    sdr: Option<Box<BackdropPipelines>>,
    layout: wgpu::BindGroupLayout,
    scene_textures: wgpu::BindGroupLayout,
    scene_mask_textures: wgpu::BindGroupLayout,
    pub(super) scene_mask_layout: wgpu::PipelineLayout,
    scene_src_in_textures: wgpu::BindGroupLayout,
    scene_src_in_layout: wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    post_layout: wgpu::PipelineLayout,
    isolate_layout: wgpu::PipelineLayout,
    seed: OnceLock<wgpu::RenderPipeline>,
    reduce: OnceLock<wgpu::RenderPipeline>,
    gaussian: OnceLock<wgpu::RenderPipeline>,
    layer_resolve: OnceLock<wgpu::RenderPipeline>,
    layer_shadow: OnceLock<wgpu::RenderPipeline>,
    layer_isolate: OnceLock<wgpu::RenderPipeline>,
    composite: FxHashMap<PassTargetKey, LayerBlendPipelines>,
    coverage: Option<wgpu::RenderPipeline>,
    material_coverage: Option<wgpu::RenderPipeline>,
    pub(super) filtered_scene_coverage: Option<wgpu::RenderPipeline>,
    scene_masks: [Option<LayerBlendPipelines>; 6],
    scene_layer: FxHashMap<(PassTargetKey, bool), LayerBlendPipelines>,
}

impl BackdropPipelines {
    const COMPOSITE_STAGES: [(&'static str, wgpu::BlendFactor, wgpu::BlendFactor); 2] = [
        (
            "fs_backdrop_coverage",
            wgpu::BlendFactor::Zero,
            wgpu::BlendFactor::OneMinusSrcAlpha,
        ),
        (
            "fs_backdrop_source",
            wgpu::BlendFactor::One,
            wgpu::BlendFactor::One,
        ),
    ];
    pub(super) const COMPOSITE_DRAW_CALLS: u32 = Self::COMPOSITE_STAGES.len() as u32;

    fn new(renderer: &WgpuUiRenderer, format: wgpu::TextureFormat) -> Self {
        let device = &renderer.device;
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler = wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(debug_labels::BIND_GROUP_LAYOUT_BACKDROP_FILTER),
            entries: &[
                texture(0),
                sampler,
                texture(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<FilterParams>() as u64),
                    },
                    count: None,
                },
            ],
        });
        let post_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(debug_labels::PIPELINE_LAYOUT_BACKDROP_FILTER),
            bind_group_layouts: &[None, Some(&layout)],
            immediate_size: 0,
        });
        let scene_textures = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(debug_labels::BIND_GROUP_LAYOUT_BACKDROP_SCENE),
            entries: &[texture(0), texture(2), texture(4)],
        });
        let scene_mask_textures =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(debug_labels::BIND_GROUP_LAYOUT_BACKDROP_MASK),
                entries: &[texture(0), sampler, texture(4)],
            });
        let scene_mask_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(debug_labels::PIPELINE_LAYOUT_BACKDROP_MASK),
            bind_group_layouts: &[Some(&renderer.frame_layout), Some(&scene_mask_textures)],
            immediate_size: 0,
        });
        let scene_src_in_textures =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(debug_labels::BIND_GROUP_LAYOUT_BACKDROP_MASK),
                entries: &[texture(0), sampler, texture(2), texture(4), texture(5)],
            });
        let scene_src_in_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(debug_labels::PIPELINE_LAYOUT_BACKDROP_MASK),
            bind_group_layouts: &[Some(&renderer.frame_layout), Some(&scene_src_in_textures)],
            immediate_size: 0,
        });
        let isolate_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(debug_labels::PIPELINE_LAYOUT_BACKDROP_SCENE),
            bind_group_layouts: &[None, Some(&scene_textures)],
            immediate_size: 0,
        });
        Self {
            sdr: None,
            format,
            post_layout,
            isolate_layout,
            seed: OnceLock::new(),
            reduce: OnceLock::new(),
            gaussian: OnceLock::new(),
            layer_resolve: OnceLock::new(),
            layer_shadow: OnceLock::new(),
            layer_isolate: OnceLock::new(),
            layout,
            scene_textures,
            scene_mask_textures,
            scene_mask_layout,
            scene_src_in_textures,
            scene_src_in_layout,
            composite: FxHashMap::default(),
            coverage: None,
            material_coverage: None,
            filtered_scene_coverage: None,
            scene_masks: Default::default(),
            scene_layer: FxHashMap::default(),
        }
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) fn initialized_stages(&self) -> [bool; 6] {
        [
            &self.seed,
            &self.reduce,
            &self.gaussian,
            &self.layer_resolve,
            &self.layer_shadow,
            &self.layer_isolate,
        ]
        .map(|slot| slot.get().is_some())
    }

    fn ensure_stages(
        &self,
        renderer: &WgpuUiRenderer,
        stages: FilterStages,
        observer: super::Observer<'_>,
    ) {
        let ensure = |slot: &OnceLock<wgpu::RenderPipeline>, label, fragment_entry, layout| {
            slot.get_or_init(|| {
                RenderPipelineSpec {
                    label,
                    layout,
                    module: renderer.shaders.external_shader(renderer, observer),
                    target: PassTargetKey::new(self.format),
                    vertex_entry: "vs_filter",
                    fragment_entry,
                    blend: None,
                    constants: &[],
                }
                .build(&renderer.device, renderer.raw_pipeline_cache(), observer)
            });
        };
        if stages.seed {
            ensure(
                &self.seed,
                debug_labels::PIPELINE_BACKDROP_SEED,
                "fs_scene_copy",
                &self.post_layout,
            );
        }
        if stages.reduce {
            ensure(
                &self.reduce,
                debug_labels::PIPELINE_BACKDROP_REDUCE,
                "fs_reduce",
                &self.post_layout,
            );
        }
        if stages.gaussian {
            ensure(
                &self.gaussian,
                debug_labels::PIPELINE_BACKDROP_GAUSSIAN,
                "fs_gaussian",
                &self.post_layout,
            );
        }
        if stages.resolve {
            ensure(
                &self.layer_resolve,
                debug_labels::PIPELINE_LAYER_RESOLVE,
                "fs_layer_resolve",
                &self.post_layout,
            );
        }
        if stages.shadow {
            ensure(
                &self.layer_shadow,
                debug_labels::PIPELINE_LAYER_SHADOW,
                "fs_layer_shadow",
                &self.post_layout,
            );
        }
        if stages.isolate {
            ensure(
                &self.layer_isolate,
                debug_labels::PIPELINE_LAYER_ISOLATE,
                "fs_layer_isolate",
                &self.isolate_layout,
            );
        }
    }

    pub(super) fn for_format(&self, format: wgpu::TextureFormat) -> &Self {
        if format.has_srgb_suffix() {
            self.sdr.as_deref().expect("SDR pipelines")
        } else {
            self
        }
    }
    pub(super) fn for_layer(&self, target: Option<PassTargetKey>) -> &Self {
        self.for_format(target.map_or(FILTER_FORMAT, |key| key.color_format()))
    }
    pub(super) fn retain_targets(&mut self, mut retain: impl FnMut(&PassTargetKey) -> bool) {
        if let Some(sdr) = &mut self.sdr {
            sdr.composite.retain(|key, _| retain(key));
            sdr.scene_layer.retain(|(key, _), _| retain(key));
        }
        self.composite.retain(|key, _| retain(key));
        self.scene_layer.retain(|(key, _), _| retain(key));
    }

    pub(super) fn composite(&self, target: PassTargetKey) -> &LayerBlendPipelines {
        &self.composite[&target]
    }

    pub(super) fn coverage(&self) -> &wgpu::RenderPipeline {
        self.coverage.as_ref().expect("backdrop coverage pipeline")
    }

    pub(super) fn material_coverage(&self) -> &wgpu::RenderPipeline {
        self.material_coverage
            .as_ref()
            .expect("material coverage pipeline")
    }

    pub(super) fn scene_mask_index(mode: BlendMode, filtered: bool) -> usize {
        let base = match mode {
            BlendMode::DstIn => 0,
            BlendMode::DstOut => 2,
            BlendMode::SrcIn => 4,
            _ => unreachable!("scene mask mode"),
        };
        base + usize::from(filtered)
    }

    pub(super) fn scene_mask(&self, mode: BlendMode, filtered: bool) -> &LayerBlendPipelines {
        self.scene_masks[Self::scene_mask_index(mode, filtered)]
            .as_ref()
            .expect("scene-backed mask pipeline")
    }

    pub(super) fn scene_layer(
        &self,
        target: PassTargetKey,
        filtered: bool,
    ) -> &LayerBlendPipelines {
        &self.scene_layer[&(target, filtered)]
    }
}

impl WgpuUiRenderer {
    pub(super) fn ensure_filter_layouts(&mut self, target: Option<PassTargetKey>) {
        if self.backdrop_pipelines.is_none() {
            self.backdrop_pipelines = Some(Box::new(BackdropPipelines::new(self, FILTER_FORMAT)));
        }
        if let Some(key) = target
            && key.color_format().has_srgb_suffix()
            && self.backdrop_pipelines.as_ref().unwrap().sdr.is_none()
        {
            let sdr = BackdropPipelines::new(self, key.color_format());
            self.backdrop_pipelines.as_mut().unwrap().sdr = Some(Box::new(sdr));
        }
    }

    pub(super) fn ensure_filter_stages(
        &mut self,
        target: Option<PassTargetKey>,
        stages: FilterStages,
        observer: super::Observer<'_>,
    ) {
        if !stages.gaussian && !stages.shadow && !stages.seed {
            return;
        }
        self.ensure_filter_layouts(target);
        self.backdrop_pipelines
            .as_ref()
            .unwrap()
            .for_layer(target)
            .ensure_stages(self, stages, observer);
    }

    pub(super) fn ensure_backdrop_pipelines(
        &mut self,
        (target, layer_target): (PassTargetKey, Option<PassTargetKey>),
        observer: super::Observer<'_>,
        usage: BackdropUsage,
    ) {
        let BackdropUsage {
            builtin_composite,
            captures_in_layer,
            coverage,
            material_coverage,
            scene_layers,
            scene_masks,
            filtered_scene_coverage,
        } = usage;
        self.ensure_filter_layouts(layer_target);
        let sdr = layer_target.is_some_and(|key| key.color_format().has_srgb_suffix());
        // Ensure external_texture.wgsl is initialized before mutably borrowing `backdrop_pipelines`.
        let _ = self.shaders.external_shader(self, observer);
        let external_module = &self.shaders.shaders[super::BuiltinShaders::EXTERNAL]
            .get()
            .expect("initialized external shader")
            .0;
        let cache = self
            .pipeline_cache
            .as_ref()
            .map(super::RendererPipelineCache::as_wgpu);
        let pipelines = self
            .backdrop_pipelines
            .as_mut()
            .expect("allocated backdrop pipelines");
        let pipelines = if sdr {
            pipelines.sdr.as_mut().unwrap()
        } else {
            pipelines
        };
        let needs_coverage = coverage && pipelines.coverage.is_none();
        let needs_material_coverage = material_coverage && pipelines.material_coverage.is_none();
        if needs_coverage || needs_material_coverage {
            let isolated = layer_target.expect("isolated backdrop target");
            let layout = self
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some(debug_labels::PIPELINE_LAYOUT_BACKDROP_COVERAGE),
                    bind_group_layouts: &[Some(&self.frame_layout)],
                    immediate_size: 0,
                });
            if needs_coverage {
                pipelines.coverage = Some(
                    RenderPipelineSpec {
                        label: debug_labels::PIPELINE_BACKDROP_COVERAGE,
                        layout: &layout,
                        module: external_module,
                        target: isolated,
                        vertex_entry: "vs_main",
                        fragment_entry: "fs_backdrop_coverage",
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        constants: &[],
                    }
                    .build(&self.device, cache, observer),
                );
            }
            if needs_material_coverage {
                pipelines.material_coverage = Some(
                    RenderPipelineSpec {
                        label: debug_labels::PIPELINE_MATERIAL_COVERAGE,
                        layout: &layout,
                        module: external_module,
                        target: isolated,
                        vertex_entry: "vs_material_coverage",
                        fragment_entry: "fs_material_coverage",
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        constants: &[],
                    }
                    .build(&self.device, cache, observer),
                );
            }
        }
        let scene_layout = || {
            self.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some(debug_labels::PIPELINE_LAYOUT_BACKDROP_SCENE),
                    bind_group_layouts: &[
                        Some(&self.frame_layout),
                        Some(&pipelines.scene_textures),
                    ],
                    immediate_size: 0,
                })
        };
        if filtered_scene_coverage && pipelines.filtered_scene_coverage.is_none() {
            pipelines.filtered_scene_coverage = Some(
                RenderPipelineSpec {
                    label: debug_labels::PIPELINE_BACKDROP_SCENE_COVERAGE,
                    layout: &scene_layout(),
                    module: external_module,
                    target: layer_target.expect("isolated backdrop target"),
                    vertex_entry: "vs_main",
                    fragment_entry: "fs_scene_mask",
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    constants: color_matrix_constants(true),
                }
                .build(&self.device, cache, observer),
            );
        }
        for (variant, needed) in scene_masks.into_iter().enumerate() {
            if !needed || pipelines.scene_masks[variant].is_some() {
                continue;
            }
            let isolated = layer_target.expect("isolated mask target");
            let filtered = variant % 2 != 0;
            if variant >= 4 {
                pipelines.scene_masks[variant] = Some(LayerBlendPipelines {
                    first: RenderPipelineSpec {
                        label: debug_labels::PIPELINE_BACKDROP_DST_IN_MASK,
                        layout: &pipelines.scene_src_in_layout,
                        module: external_module,
                        target: isolated,
                        vertex_entry: "vs_main",
                        fragment_entry: "fs_scene_src_in",
                        blend: None,
                        constants: color_matrix_constants(filtered),
                    }
                    .build(&self.device, cache, observer),
                    second: None,
                });
                continue;
            }
            let invert = variant >= 2;
            let dst_in = wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::SrcAlpha,
                operation: wgpu::BlendOperation::Add,
            };
            let additive = wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            };
            pipelines.scene_masks[variant] = Some(LayerBlendPipelines {
                first: RenderPipelineSpec {
                    label: debug_labels::PIPELINE_BACKDROP_DST_IN_MASK,
                    layout: &pipelines.scene_mask_layout,
                    module: external_module,
                    target: isolated,
                    vertex_entry: "vs_main",
                    fragment_entry: if invert { "fs_dst_out" } else { "fs_dst_in" },
                    blend: Some(wgpu::BlendState {
                        color: dst_in,
                        alpha: dst_in,
                    }),
                    constants: color_matrix_constants(filtered),
                }
                .build(&self.device, cache, observer),
                second: Some(
                    RenderPipelineSpec {
                        label: debug_labels::PIPELINE_BACKDROP_DST_IN_UNDERLAY,
                        layout: &pipelines.scene_mask_layout,
                        module: external_module,
                        target: isolated,
                        vertex_entry: "vs_main",
                        fragment_entry: if invert {
                            "fs_scene_dst_out_underlay"
                        } else {
                            "fs_scene_dst_in_underlay"
                        },
                        blend: Some(wgpu::BlendState {
                            color: additive,
                            alpha: additive,
                        }),
                        constants: color_matrix_constants(filtered),
                    }
                    .build(&self.device, cache, observer),
                ),
            });
        }
        // Deduplicate root, prefix, and isolated targets on the stack before building pipelines.
        let mut target_keys = [None; 3];
        let mut target_count = 0;
        for candidate in [
            Some(target),
            Some(target.backdrop_prefix()),
            layer_target.filter(|_| captures_in_layer || scene_layers.contains(&true)),
        ]
        .into_iter()
        .flatten()
        {
            if !target_keys[..target_count].contains(&Some(candidate)) {
                target_keys[target_count] = Some(candidate);
                target_count += 1;
            }
        }
        let mut pending_scene_layers = [None; 6];
        let mut pending_count = 0;
        for key in target_keys[..target_count].iter().flatten().copied() {
            if builtin_composite {
                pipelines.composite.entry(key).or_insert_with(|| {
                    let layout =
                        self.device
                            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                                label: Some(debug_labels::PIPELINE_LAYOUT_BACKDROP_COMPOSITE),
                                bind_group_layouts: &[
                                    Some(&self.frame_layout),
                                    Some(&pipelines.layout),
                                ],
                                immediate_size: 0,
                            });
                    let make = |key, (fragment, src_factor, dst_factor)| {
                        let component = wgpu::BlendComponent {
                            src_factor,
                            dst_factor,
                            operation: wgpu::BlendOperation::Add,
                        };
                        let blend = wgpu::BlendState {
                            color: component,
                            alpha: component,
                        };
                        RenderPipelineSpec {
                            label: debug_labels::PIPELINE_BACKDROP_COMPOSITE,
                            layout: &layout,
                            module: external_module,
                            target: key,
                            vertex_entry: "vs_main",
                            fragment_entry: fragment,
                            blend: Some(blend),
                            constants: &[],
                        }
                        .build(&self.device, cache, observer)
                    };
                    // The live attachment can contain slots absent from the captured prefix.
                    let [coverage, source] = BackdropPipelines::COMPOSITE_STAGES;
                    LayerBlendPipelines {
                        first: make(key.with_read_only_depth_stencil(), coverage),
                        second: Some(make(key, source)),
                    }
                });
            }
            for (variant, needed) in scene_layers.into_iter().enumerate() {
                if !needed {
                    continue;
                }
                let filtered = variant != 0;
                if !pipelines.scene_layer.contains_key(&(key, filtered)) {
                    pending_scene_layers[pending_count] = Some((key, filtered));
                    pending_count += 1;
                }
            }
        }
        if pending_count > 0 {
            let layout = scene_layout();
            for (key, filtered) in pending_scene_layers[..pending_count]
                .iter()
                .flatten()
                .copied()
            {
                let built = self
                    .shaders
                    .scene_layer(self, &layout, key, filtered, observer);
                let pipelines = self.backdrop_pipelines.as_mut().unwrap();
                let pipelines = if sdr {
                    pipelines.sdr.as_mut().unwrap()
                } else {
                    pipelines
                };
                pipelines.scene_layer.insert((key, filtered), built);
            }
        }
    }

    pub(super) fn scene_layer_binding(&self, views: [&wgpu::TextureView; 3]) -> wgpu::BindGroup {
        let pipelines = self
            .backdrop_pipelines
            .as_ref()
            .expect("backdrop pipelines");
        let entries = std::array::from_fn::<_, 3, _>(|i| wgpu::BindGroupEntry {
            binding: i as u32 * 2,
            resource: wgpu::BindingResource::TextureView(views[i]),
        });
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(debug_labels::BIND_GROUP_BACKDROP_SCENE),
            layout: &pipelines.scene_textures,
            entries: &entries,
        })
    }

    pub(super) fn scene_mask_binding(
        &self,
        mask: &wgpu::TextureView,
        underlay: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let pipelines = self
            .backdrop_pipelines
            .as_ref()
            .expect("backdrop pipelines");
        let sampler = &self.samplers[&TextureSamplerDesc::LINEAR].sampler;
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(debug_labels::BIND_GROUP_BACKDROP_MASK),
            layout: &pipelines.scene_mask_textures,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(mask),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(underlay),
                },
            ],
        })
    }

    pub(super) fn scene_src_in_binding(&self, views: [&wgpu::TextureView; 4]) -> wgpu::BindGroup {
        let pipelines = self
            .backdrop_pipelines
            .as_ref()
            .expect("backdrop pipelines");
        let mut entries =
            [0, 2, 4, 5]
                .into_iter()
                .zip(views)
                .map(|(binding, view)| wgpu::BindGroupEntry {
                    binding,
                    resource: wgpu::BindingResource::TextureView(view),
                });
        let textures: [_; 4] = std::array::from_fn(|_| entries.next().expect("scene texture"));
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(debug_labels::BIND_GROUP_BACKDROP_MASK),
            layout: &pipelines.scene_src_in_textures,
            entries: &[
                textures[0].clone(),
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(
                        &self.samplers[&TextureSamplerDesc::LINEAR].sampler,
                    ),
                },
                textures[1].clone(),
                textures[2].clone(),
                textures[3].clone(),
            ],
        })
    }

    fn material_backdrop_binding(
        &self,
        sharp: &wgpu::TextureView,
        blurred: &wgpu::TextureView,
        params: MaterialBackdropParams,
    ) -> MaterialBackdropBinding {
        let uniform = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(debug_labels::BUFFER_BACKDROP_MATERIAL),
            size: size_of::<MaterialBackdropParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(debug_labels::BIND_GROUP_BACKDROP_MATERIAL),
            layout: &self.backdrop_material_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(sharp),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(blurred),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(
                        &self.samplers[&TextureSamplerDesc::LINEAR].sampler,
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        MaterialBackdropBinding {
            group,
            pin: Arc::new(()),
            uniform,
            params,
            valid: false,
            pending: false,
        }
    }

    fn filter_binding(
        &self,
        source: &wgpu::TextureView,
        filtered: &wgpu::TextureView,
        params: FilterParams,
    ) -> FilterBinding {
        let pipelines = self
            .backdrop_pipelines
            .as_ref()
            .expect("backdrop pipelines");
        let uniform = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(debug_labels::BUFFER_BACKDROP_FILTER),
            size: size_of::<FilterParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(debug_labels::BIND_GROUP_BACKDROP_FILTER),
            layout: &pipelines.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(
                        &self.samplers[&TextureSamplerDesc::LINEAR].sampler,
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(filtered),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        FilterBinding {
            group,
            pin: Arc::new(()),
            uniform,
            params,
            valid: false,
            pending: false,
        }
    }

    pub(super) fn prepare_root_backdrop(
        &self,
        state: &mut UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        (size, scissor): ([u32; 2], [u32; 4]),
        source: BackdropSource<'_>,
        uploads: &mut CaptureUploads<'_>,
        slots: Option<&mut CaptureSlots<'_>>,
    ) -> Result<(), RenderError> {
        let frame = state.prepared.as_ref().expect("prepared backdrop");
        let mut encoder = EncoderDebugGroup::new(encoder, debug_labels::GROUP_WGPU_BACKDROP);
        let projection = screen_projection(frame.signature.logical_size, frame.signature.target);
        let mut target = RecordTarget::root(state, frame, size, projection);
        target.key = frame.signature.target.backdrop_prefix();
        target.backdrop_prefix = true;
        target.scissor = scissor;
        let backdrop = state.backdrop.as_mut().expect("backdrop state");
        backdrop.pins.reuse();
        let (view, load) = if backdrop.reads_root {
            let (view, load) =
                self.capture_root_scene(&mut encoder, &mut backdrop.scratch, target, source);
            if matches!(source, BackdropSource::Copy(_)) {
                state.last_stats.backdrop_copy(view.texture(), size);
            }
            (Some(view), load)
        } else {
            backdrop.scratch = None;
            (None, LoadOp::Clear(wgpu::Color::TRANSPARENT))
        };
        let mut parents = std::mem::take(&mut backdrop.parents);
        let result = self.record_captures(
            state,
            &mut encoder,
            LayerPass::new(target, view, load, 0..state.resources.len()),
            &mut parents,
            (uploads, slots),
        );
        let backdrop = state.backdrop.as_mut().expect("backdrop state");
        parents.clear();
        backdrop.parents = parents;
        backdrop.pins.retire(&mut encoder);
        let incomplete = result.is_err();
        backdrop
            .seeds
            .retain(|_, seed| std::mem::take(&mut seed.used) || incomplete);
        result?;
        backdrop.prepared_region = Some((size, scissor));
        Ok(())
    }

    fn capture_root_scene(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        scratch: &mut Option<wgpu::TextureView>,
        target: RecordTarget,
        source: BackdropSource<'_>,
    ) -> (wgpu::TextureView, LoadOp<wgpu::Color>) {
        let format = target.key.color_format();
        let extent = attachment_extent(target.pixels.size);
        if scratch
            .as_ref()
            .is_none_or(|view| view.texture().format() != format || view.texture().size() != extent)
        {
            *scratch = Some(
                attachment_texture(
                    self,
                    debug_labels::TEXTURE_BACKDROP_CAPTURE,
                    format,
                    extent,
                    ROOT_CAPTURE_USAGE,
                )
                .create_view(&debug_labels::view_descriptor(
                    debug_labels::VIEW_BACKDROP_CAPTURE,
                )),
            );
        }
        let view = scratch.as_ref().expect("allocated capture").clone();
        let load = match source {
            BackdropSource::Clear(color) => LoadOp::Clear(color),
            BackdropSource::Copy(scene) => {
                encoder.insert_debug_marker(debug_labels::MARKER_BACKDROP_CAPTURE);
                encoder.copy_texture_to_texture(
                    scene.as_image_copy(),
                    view.texture().as_image_copy(),
                    extent,
                );
                LoadOp::Load
            }
        };
        (view, load)
    }
}

fn record_filter(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    output: &wgpu::TextureView,
    binding: &FilterBinding,
    size: [u32; 2],
    pins: &mut Vec<Arc<()>>,
) {
    pins.push(Arc::clone(&binding.pin));
    record_filter_pass(encoder, pipeline, output, &binding.group, size);
}

fn record_filter_pass(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    output: &wgpu::TextureView,
    group: &wgpu::BindGroup,
    [width, height]: [u32; 2],
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(debug_labels::PASS_BACKDROP_FILTER),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: output,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.insert_debug_marker(debug_labels::MARKER_BACKDROP_FILTER);
    pass.set_scissor_rect(0, 0, width, height);
    pass.set_pipeline(pipeline);
    pass.set_bind_group(1, group, &[]);
    pass.draw(0..4, 0..1);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

#[cfg(test)]
#[test]
fn fractional_offscreen_bounds_keep_their_subpixel_backdrop_padding() {
    let visible = Bounds {
        min: [14.25, 8.75],
        max: [46.25, 30.25],
    };
    let scale = 1.5;
    let draw = BackdropDraw::new(visible, 4.0, scale, 1.0);
    assert_eq!((draw.sigma, draw.reductions), (3.0, 0));
    for axis in 0..2 {
        let before = (visible.min[axis] - draw.sample_bounds.min[axis]) * scale;
        let after = (draw.sample_bounds.max[axis] - visible.max[axis]) * scale;
        assert!((before - 11.0).abs() < 1e-5 && (after - 11.0).abs() < 1e-5);
    }
}

#[cfg(test)]
#[test]
fn backdrop_flux_counts_both_composites_for_each_destination_sample() {
    let pixels = PixelRegion {
        origin: [0; 2],
        size: [16, 16],
    };
    let draw = BackdropDraw::new(
        Bounds {
            min: [0.0; 2],
            max: [16.0; 2],
        },
        4.0,
        1.0,
        1.0,
    );
    let work = |samples| draw.filter_work(pixels, 1.0, samples, (None, 0, 4096));
    let [
        (copy_and_filter, base),
        (single_passes, single),
        (msaa_passes, msaa),
    ] = [0, 1, 4].map(work);
    assert_eq!(single_passes, copy_and_filter);
    assert_eq!(msaa_passes, copy_and_filter);
    assert_eq!(single - base, 2 * 16 * 16);
    assert_eq!(msaa - single, 2 * 16 * 16 * 3);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn equal_root_prefix_and_layer_targets_compile_scene_layer_once() {
    let instance = wgpu::Instance::default();
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        return;
    };
    let (device, _) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let Some(target) = renderer.isolated_layer_target() else {
        return;
    };
    assert_eq!(target, target.backdrop_prefix());
    renderer.ensure_filter_layouts(None);

    let before = device.get_internal_counters().hal.render_pipelines.read();
    renderer.ensure_backdrop_pipelines(
        (target, Some(target)),
        None,
        BackdropUsage {
            captures_in_layer: true,
            coverage: true,
            scene_layers: [true, false],
            ..Default::default()
        },
    );
    let after_raw = device.get_internal_counters().hal.render_pipelines.read();
    // 1 coverage + 2 scene_layer stages (builtin_composite is false so 2 composite stages are skipped).
    assert_eq!(after_raw - before, 3);

    renderer.ensure_backdrop_pipelines(
        (target, Some(target)),
        None,
        BackdropUsage {
            builtin_composite: true,
            captures_in_layer: true,
            coverage: true,
            scene_layers: [true, false],
            ..Default::default()
        },
    );
    let after = device.get_internal_counters().hal.render_pipelines.read();
    // 1 coverage + 2 composite stages + 2 scene_layer stages (not 6 duplicate scene_layer stages).
    assert_eq!(after - before, 5);

    renderer.ensure_backdrop_pipelines(
        (target, Some(target)),
        None,
        BackdropUsage {
            builtin_composite: true,
            captures_in_layer: true,
            coverage: true,
            scene_layers: [true, false],
            ..Default::default()
        },
    );
    let repeat = device.get_internal_counters().hal.render_pipelines.read();
    assert_eq!(repeat, after);
}
