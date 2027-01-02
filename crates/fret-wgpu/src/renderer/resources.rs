//! Device-shared bind group layouts and external texture registrations.

#[cfg(feature = "vello")]
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    any::Any,
    borrow::Cow,
    num::NonZeroU64,
    sync::{Arc, Mutex, PoisonError},
};

use fret_render::{
    AlphaMode, ColorTransfer,
    capacity::{CapacityWindow, trim_target},
};
use wgpu::util::DeviceExt;

use crate::debug_labels;

use super::{
    Bounds, RenderError, UiPassState,
    clip::GpuClip,
    instances::{MaterialInstance, ScrollGroup, UploadCache},
    uniforms::{Globals, binding_size},
};

pub(super) fn frame_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let entry = |binding, ty, size, has_dynamic_offset| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset,
            min_binding_size: NonZeroU64::new(size as u64),
        },
        count: None,
    };
    let storage = wgpu::BufferBindingType::Storage { read_only: true };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(debug_labels::BIND_GROUP_LAYOUT_FRAME),
        entries: &[
            entry(
                0,
                wgpu::BufferBindingType::Uniform,
                size_of::<Globals>(),
                true,
            ),
            entry(1, storage, size_of::<MaterialInstance>(), false),
            entry(2, storage, size_of::<GpuClip>(), false),
        ],
    })
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ScrollCoverageQuad {
    pub group: u32,
    pub local: Bounds,
    pub clip: Bounds,
}

#[derive(Debug)]
pub(super) struct FrameBuffers {
    pub instances: wgpu::Buffer,
    pub clips: wgpu::Buffer,
    pub uploads: UploadCache,
    pub scroll_groups: Vec<ScrollGroup>,
    pub scroll_static_shaded_pixels: u64,
    pub scroll_coverage_quads: Vec<ScrollCoverageQuad>,
    window: CapacityWindow<2>,
    usage: [usize; 2],
    trim_peak: Option<[usize; 2]>,
    retained: CapacityWindow<14>,
}

impl FrameBuffers {
    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            instances: storage_buffer(
                device,
                size_of::<MaterialInstance>() as u64,
                debug_labels::BUFFER_FRAME_INSTANCES,
            ),
            clips: storage_buffer(
                device,
                size_of::<GpuClip>() as u64,
                debug_labels::BUFFER_FRAME_CLIPS,
            ),
            uploads: UploadCache::default(),
            scroll_groups: Vec::new(),
            scroll_static_shaded_pixels: 0,
            scroll_coverage_quads: Vec::new(),
            window: CapacityWindow::default(),
            usage: [0; 2],
            trim_peak: None,
            retained: CapacityWindow::default(),
        }
    }

    pub fn observe_reuse(&mut self) {
        if let Some(peak) = self.window.observe(self.usage) {
            self.trim_peak = Some(peak);
        }
    }

    pub fn grow(
        &mut self,
        device: &wgpu::Device,
        instance_bytes: u64,
        clip_bytes: u64,
        limit: u64,
    ) -> [bool; 2] {
        self.usage = [instance_bytes as usize, clip_bytes as usize];
        self.observe_reuse();
        // Reclaim storage when publishing new data. A prepare-signature hit can keep
        // its existing buffers and bind groups without recollecting or uploading.
        let trim_peak = self.trim_peak.take();
        let mut resized = [false; 2];
        for (index, (buffer, bytes, minimum, label)) in [
            (
                &mut self.instances,
                instance_bytes,
                size_of::<MaterialInstance>(),
                debug_labels::BUFFER_FRAME_INSTANCES,
            ),
            (
                &mut self.clips,
                clip_bytes,
                size_of::<GpuClip>(),
                debug_labels::BUFFER_FRAME_CLIPS,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let current = buffer.size();
            let capacity = if bytes > current {
                bytes.next_power_of_two().min(limit)
            } else if let Some(target) = trim_peak.and_then(|peak| {
                trim_target(
                    current as usize,
                    peak[index].max(bytes as usize).max(minimum),
                )
            }) {
                (target.next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT as usize) as u64).min(current)
            } else {
                current
            };
            if capacity != current {
                *buffer = storage_buffer(device, capacity, label);
                resized[index] = true;
            }
        }
        resized
    }

    pub fn bind_group(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        globals: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(debug_labels::BIND_GROUP_FRAME),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: globals,
                        offset: 0,
                        size: Some(binding_size()),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.instances.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.clips.as_entire_binding(),
                },
            ],
        })
    }
}

impl UiPassState {
    pub(super) fn observe_retained_capacity(&mut self, device: &wgpu::Device) {
        if let Some(layers) = &mut self.layers {
            layers.age_idle_textures();
        }
        let geometry = &mut self.geometry;
        macro_rules! observe {
            ($($column:expr),+ $(,)?) => {
                if let Some(peak) = self.frame_buffers.retained.observe([$($column.len()),+]) {
                    let mut peak = peak.into_iter();
                    $(if let Some(target) = trim_target($column.capacity(), peak.next().unwrap()) {
                        $column.shrink_to(target);
                    })+
                }
            };
        }
        observe!(
            self.resources,
            geometry.clips,
            geometry.clip_records,
            geometry.polygon_planes,
            geometry.transform_stack,
            geometry.transforms,
            geometry.transform_ids,
            geometry.backdrops,
            geometry.render_slots,
            geometry.gpu_clips,
            self.revisions.textures,
            self.revisions.materials,
            self.frame_buffers.scroll_groups,
            self.frame_buffers.scroll_coverage_quads,
        );
        self.frame_buffers.uploads.observe();
        if self
            .paint_buffers
            .as_mut()
            .is_some_and(|buffers| buffers.observe_idle())
        {
            self.paint_buffers = None;
        }
        self.uniforms
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .observe_prepare(device);
    }
}

pub(super) fn storage_buffer(device: &wgpu::Device, size: u64, label: &str) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod retained_capacity_tests;

pub(super) fn texture_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    sampled_texture_layout(device, wgpu::TextureViewDimension::D2)
}

pub(super) fn sampled_texture_layout(
    device: &wgpu::Device,
    dimension: wgpu::TextureViewDimension,
) -> wgpu::BindGroupLayout {
    texture_bind_group_layout(device, dimension, false)
}

pub(super) fn image_texture_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    texture_bind_group_layout(device, wgpu::TextureViewDimension::D2, true)
}

fn texture_bind_group_layout(
    device: &wgpu::Device,
    dimension: wgpu::TextureViewDimension,
    sampling_params: bool,
) -> wgpu::BindGroupLayout {
    let entries = [
        wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: dimension,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(16),
            },
            count: None,
        },
    ];
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(debug_labels::BIND_GROUP_LAYOUT_TEXTURE),
        entries: &entries[..2 + usize::from(sampling_params)],
    })
}

pub(crate) fn texture_binding(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(debug_labels::BIND_GROUP_TEXTURE),
        layout,
        entries: &sampled_texture_entries(sampler, view),
    })
}

fn sampled_texture_entries<'a>(
    sampler: &'a wgpu::Sampler,
    view: &'a wgpu::TextureView,
) -> [wgpu::BindGroupEntry<'a>; 2] {
    [
        wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(view),
        },
        wgpu::BindGroupEntry {
            binding: 1,
            resource: wgpu::BindingResource::Sampler(sampler),
        },
    ]
}

/// Addressing and filtering for a registered 2D texture view.
/// Defaults to clamp-to-edge and nearest filtering. `ClampToBorder` requires the
/// corresponding optional wgpu device feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TextureSamplerDesc {
    /// Addressing outside the view along the U axis.
    pub address_mode_u: wgpu::AddressMode,
    /// Addressing outside the view along the V axis.
    pub address_mode_v: wgpu::AddressMode,
    /// Texel filter for magnification.
    pub mag_filter: wgpu::FilterMode,
    /// Texel filter for minification.
    pub min_filter: wgpu::FilterMode,
    /// Filter for sampling between mip levels.
    pub mipmap_filter: wgpu::MipmapFilterMode,
    /// Values above one require linear minification, magnification, and mip filtering.
    /// Requests are clamped to `1..=16` and fall back to one when unsupported.
    pub anisotropy_clamp: u16,
}

impl Default for TextureSamplerDesc {
    fn default() -> Self {
        Self {
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Self::LINEAR
        }
    }
}

impl TextureSamplerDesc {
    /// Clamp-to-edge with bilinear sampling and nearest mip selection.
    pub const LINEAR: Self = Self {
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        anisotropy_clamp: 1,
    };

    /// Configures addressing and filtering from this sampler preset.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    pub(super) fn normalized(mut self, anisotropic_filtering: bool) -> Self {
        self.anisotropy_clamp = if anisotropic_filtering
            && self.mag_filter == wgpu::FilterMode::Linear
            && self.min_filter == wgpu::FilterMode::Linear
            && self.mipmap_filter == wgpu::MipmapFilterMode::Linear
        {
            self.anisotropy_clamp.clamp(1, 16)
        } else {
            1
        };
        self
    }

    pub(super) fn simple_sampling(self, levels: u32) -> bool {
        levels == 1
            && self.address_mode_u == wgpu::AddressMode::ClampToEdge
            && self.address_mode_v == wgpu::AddressMode::ClampToEdge
            && self.mag_filter == self.min_filter
            && self.anisotropy_clamp == 1
    }

    pub(super) fn create(self, device: &wgpu::Device) -> wgpu::Sampler {
        device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some(debug_labels::SAMPLER_TEXTURE),
            address_mode_u: self.address_mode_u,
            address_mode_v: self.address_mode_v,
            mag_filter: self.mag_filter,
            min_filter: self.min_filter,
            mipmap_filter: self.mipmap_filter,
            anisotropy_clamp: self.anisotropy_clamp,
            ..Default::default()
        })
    }
}

#[derive(Debug, Clone)]
pub(super) struct ImageSampler {
    pub sampler: wgpu::Sampler,
    params: wgpu::Buffer,
}

impl ImageSampler {
    pub fn new(device: &wgpu::Device, desc: TextureSamplerDesc) -> Self {
        // Matches the addressing and filtering bits in the private image shader ABI.
        let filters = u32::from(desc.mag_filter == wgpu::FilterMode::Linear)
            | (u32::from(desc.min_filter == wgpu::FilterMode::Linear) << 1)
            | (u32::from(desc.mipmap_filter == wgpu::MipmapFilterMode::Linear) << 2);
        let params = [
            desc.address_mode_u as u32,
            desc.address_mode_v as u32,
            filters,
            u32::from(desc.anisotropy_clamp),
        ];
        Self {
            sampler: desc.create(device),
            params: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(debug_labels::BUFFER_IMAGE_SAMPLER),
                contents: bytemuck::bytes_of(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            }),
        }
    }

    pub fn bind(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let [texture, sampler] = sampled_texture_entries(&self.sampler, view);
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(debug_labels::BIND_GROUP_IMAGE),
            layout,
            entries: &[
                texture,
                sampler,
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.params.as_entire_binding(),
                },
            ],
        })
    }
}

#[cfg(test)]
mod sampler_tests;

/// A filterable 2D view or a recipe for creating one during texture registration.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ExternalTextureDesc {
    source: TextureSource,
    pub(super) renderer_id: Option<Arc<()>>,
    view_format: Option<wgpu::TextureFormat>,
    #[cfg(feature = "vello")]
    pub(super) producer_revision: Option<Arc<AtomicU64>>,
    #[cfg(feature = "vello")]
    pub(super) replaced_producer_write: Option<ProducerWrite>,
    /// Transfer of RGB values returned by sampling the view.
    pub transfer: ColorTransfer,
    /// Whether the sampled RGB is premultiplied by alpha.
    pub alpha: AlphaMode,
    /// Addressing and filtering for the sampled view.
    pub sampler: TextureSamplerDesc,
    /// Optional lease on the caller's backing resource, for example a pooled render target.
    pub owner: Option<TextureLease>,
}

#[derive(Debug, Clone)]
enum TextureSource {
    View(wgpu::TextureView),
    Descriptor {
        texture: wgpu::Texture,
        view: wgpu::wgt::TextureViewDescriptor<Option<Cow<'static, str>>>,
    },
}

/// A thread-safe caller-owned lease retained through GPU completion on all targets.
pub type TextureLease = Arc<dyn Any + Send + Sync>;

impl ExternalTextureDesc {
    /// Wraps a view whose samples are already linear, including hardware-decoded sRGB.
    /// For [`ColorTransfer::Srgb`], use [`Self::from_texture`] or [`Self::from_texture_view`]
    /// so registration can verify the view format. wgpu exposes only the backing format here.
    pub fn new(
        view: wgpu::TextureView,
        transfer: ColorTransfer,
        alpha: AlphaMode,
        sampler: TextureSamplerDesc,
    ) -> Self {
        Self {
            renderer_id: None,
            source: TextureSource::View(view),
            view_format: None,
            #[cfg(feature = "vello")]
            producer_revision: None,
            #[cfg(feature = "vello")]
            replaced_producer_write: None,
            transfer,
            alpha,
            sampler,
            owner: None,
        }
    }

    /// Stamp a descriptor at production time, before queuing it for registration.
    /// Clones retain this identity, including across device and instance rebuilds.
    #[must_use]
    pub fn for_renderer(mut self, renderer: &super::WgpuUiRenderer) -> Self {
        self.renderer_id
            .get_or_insert_with(|| Arc::clone(&renderer.id));
        self
    }

    /// Returns the caller-supplied view, if one was supplied at construction.
    pub fn view(&self) -> Option<&wgpu::TextureView> {
        match &self.source {
            TextureSource::View(view) => Some(view),
            TextureSource::Descriptor { .. } => None,
        }
    }

    /// Returns the backing texture for either source.
    pub fn texture(&self) -> &wgpu::Texture {
        match &self.source {
            TextureSource::View(view) => view.texture(),
            TextureSource::Descriptor { texture, .. } => texture,
        }
    }

    /// Attaches a lease on the caller's backing resource.
    pub fn with_owner(mut self, owner: TextureLease) -> Self {
        self.owner = Some(owner);
        self
    }

    /// Edits the sampling options or owner before registration.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Retains the texture and creates its default sampling view during registration.
    pub fn from_texture(
        texture: wgpu::Texture,
        transfer: ColorTransfer,
        alpha: AlphaMode,
        sampler: TextureSamplerDesc,
    ) -> Self {
        Self::from_static_texture_view(
            texture,
            debug_labels::VIEW_EXTERNAL_TEXTURE,
            transfer,
            alpha,
            sampler,
        )
    }

    pub(crate) fn from_static_texture_view(
        texture: wgpu::Texture,
        label: &'static str,
        transfer: ColorTransfer,
        alpha: AlphaMode,
        sampler: TextureSamplerDesc,
    ) -> Self {
        let view = debug_labels::view_descriptor(label).map_label(|label| label.map(Cow::Borrowed));
        Self::described_owned(texture, view, transfer, alpha, sampler)
    }

    /// Copies the descriptor for view creation inside the registration's error scopes.
    /// Reinterpretations must be listed in the backing texture's `view_formats`.
    pub fn from_texture_view(
        texture: &wgpu::Texture,
        view: &wgpu::TextureViewDescriptor<'_>,
        transfer: ColorTransfer,
        alpha: AlphaMode,
        sampler: TextureSamplerDesc,
    ) -> Self {
        Self::described_owned(
            texture.clone(),
            view.map_label(|label| label.map(|label| Cow::Owned(label.to_owned()))),
            transfer,
            alpha,
            sampler,
        )
    }

    fn described_owned(
        texture: wgpu::Texture,
        view: wgpu::wgt::TextureViewDescriptor<Option<Cow<'static, str>>>,
        transfer: ColorTransfer,
        alpha: AlphaMode,
        sampler: TextureSamplerDesc,
    ) -> Self {
        let view_format = view
            .format
            .or_else(|| texture.format().aspect_specific_format(view.aspect));
        Self {
            renderer_id: None,
            source: TextureSource::Descriptor { texture, view },
            view_format,
            #[cfg(feature = "vello")]
            producer_revision: None,
            #[cfg(feature = "vello")]
            replaced_producer_write: None,
            transfer,
            alpha,
            sampler,
            owner: None,
        }
    }

    #[cfg(feature = "vello")]
    pub(crate) fn from_default_view(
        view: wgpu::TextureView,
        transfer: ColorTransfer,
        alpha: AlphaMode,
        sampler: TextureSamplerDesc,
    ) -> Self {
        Self {
            view_format: Some(view.texture().format()),
            producer_revision: Some(Arc::default()),
            ..Self::new(view, transfer, alpha, sampler)
        }
    }

    #[cfg(feature = "vello")]
    pub(crate) fn publish_producer_write(&self) {
        if let Some(revision) = &self.producer_revision {
            revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[cfg(feature = "vello")]
    pub(crate) fn coalesce_replaced_producer_write(&mut self, old: &Self) {
        self.replaced_producer_write =
            old.producer_revision
                .as_ref()
                .map(|revision| ProducerWrite {
                    revision: Arc::clone(revision),
                    baseline: revision.load(Ordering::Relaxed),
                });
    }

    #[cfg(feature = "vello")]
    pub(crate) fn clear_replaced_producer_write(&mut self) {
        self.replaced_producer_write = None;
    }

    pub(super) fn resolve_view(&self) -> Cow<'_, wgpu::TextureView> {
        match &self.source {
            TextureSource::View(view) => Cow::Borrowed(view),
            TextureSource::Descriptor { texture, view } => {
                Cow::Owned(texture.create_view(&view.map_label(Option::as_deref)))
            }
        }
    }

    pub(super) fn view_format(&self) -> Option<wgpu::TextureFormat> {
        self.view_format
    }

    pub(super) fn sample_flags(&self) -> u32 {
        u32::from(self.alpha == AlphaMode::Premultiplied)
            | (u32::from(self.transfer == ColorTransfer::Srgb) << 1)
    }
}

#[derive(Debug, Clone)]
pub(super) struct TextureBinding {
    pub simple_sampling: bool,
    pub group: wgpu::BindGroup,
    pub owner: Option<TextureLease>,
    #[cfg(feature = "vello")]
    pub producer_revision: Option<Arc<AtomicU64>>,
    #[cfg(feature = "vello")]
    pub replaced_producer_write: Option<ProducerWrite>,
}

#[cfg(feature = "vello")]
#[derive(Debug, Clone)]
pub(super) struct ProducerWrite {
    revision: Arc<AtomicU64>,
    baseline: u64,
}

#[derive(Debug)]
pub(super) struct TextureSlot {
    pub registration: Option<u64>,
    pub geometry_revision: u64,
    pub flags: u32,
    binding: SlotBinding,
}

type PublishedBinding = Arc<Mutex<RegisteredBinding>>;

#[derive(Debug)]
pub(super) struct RegisteredBinding {
    binding: TextureBinding,
    revision: u64,
    #[cfg(feature = "vello")]
    producer_baseline: u64,
}

impl RegisteredBinding {
    fn new(binding: TextureBinding, revision: u64) -> Self {
        #[cfg(feature = "vello")]
        let binding = TextureBinding {
            replaced_producer_write: None,
            ..binding
        };
        Self {
            #[cfg(feature = "vello")]
            producer_baseline: Self::producer_revision(&binding),
            binding,
            revision,
        }
    }

    #[cfg(feature = "vello")]
    fn producer_revision(binding: &TextureBinding) -> u64 {
        binding
            .producer_revision
            .as_ref()
            .map_or(0, |revision| revision.load(Ordering::Relaxed))
    }

    fn content_revision(&self) -> u64 {
        #[cfg(feature = "vello")]
        return self.revision_at(Self::producer_revision(&self.binding));
        #[cfg(not(feature = "vello"))]
        self.revision
    }

    #[cfg(feature = "vello")]
    fn revision_at(&self, producer_revision: u64) -> u64 {
        self.revision
            .wrapping_add(producer_revision.wrapping_sub(self.producer_baseline))
    }
}

#[derive(Debug)]
enum SlotBinding {
    Published(PublishedBinding),
    Candidate(Mutex<CandidateBinding>),
}

#[derive(Debug)]
pub(super) enum CandidateBinding {
    Pending(TextureBinding),
    // After commit, passes prepared before and during a same-mode swap share this binding.
    Published(PublishedBinding),
    Invalidated,
}

impl TextureSlot {
    pub(super) fn new(
        geometry_revision: u64,
        flags: u32,
        binding: TextureBinding,
        registration: Option<u64>,
    ) -> Self {
        Self {
            registration,
            geometry_revision,
            flags,
            binding: SlotBinding::Published(Arc::new(Mutex::new(RegisteredBinding::new(
                binding, 0,
            )))),
        }
    }

    pub(super) fn staged(geometry_revision: u64, flags: u32, binding: TextureBinding) -> Self {
        Self {
            registration: None,
            geometry_revision,
            flags,
            binding: SlotBinding::Candidate(Mutex::new(CandidateBinding::Pending(binding))),
        }
    }

    pub(super) fn mark_updated(&self) -> bool {
        let Some(published) = self.published_binding() else {
            return false;
        };
        let mut binding = published.lock().unwrap_or_else(PoisonError::into_inner);
        binding.revision = binding.revision.wrapping_add(1);
        true
    }

    pub(super) fn content_revision(&self) -> u64 {
        self.published_binding().map_or(0, |binding| {
            binding
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .content_revision()
        })
    }

    fn published_binding(&self) -> Option<PublishedBinding> {
        match &self.binding {
            SlotBinding::Published(binding) => Some(Arc::clone(binding)),
            SlotBinding::Candidate(candidate) => {
                match &*candidate.lock().unwrap_or_else(PoisonError::into_inner) {
                    CandidateBinding::Published(binding) => Some(Arc::clone(binding)),
                    CandidateBinding::Pending(_) | CandidateBinding::Invalidated => None,
                }
            }
        }
    }

    pub(super) fn replace_binding(&self, binding: TextureBinding) -> Result<(), ()> {
        let published = self.published_binding().ok_or(())?;
        drop(replace_texture_binding(&published, binding));
        Ok(())
    }

    pub(super) fn publish(&self, original: Option<&Self>) -> Option<TextureBinding> {
        let SlotBinding::Candidate(candidate) = &self.binding else {
            return None;
        };
        let mut candidate = candidate.lock().unwrap_or_else(PoisonError::into_inner);
        let binding = match std::mem::replace(&mut *candidate, CandidateBinding::Invalidated) {
            CandidateBinding::Pending(binding) => binding,
            other => {
                *candidate = other;
                return None;
            }
        };
        if let Some(shared) = original
            .filter(|slot| slot.geometry_revision == self.geometry_revision)
            .and_then(Self::published_binding)
        {
            let old = replace_texture_binding(&shared, binding);
            *candidate = CandidateBinding::Published(shared);
            drop(candidate);
            Some(old)
        } else {
            *candidate = CandidateBinding::Published(Arc::new(Mutex::new(RegisteredBinding::new(
                binding, 0,
            ))));
            None
        }
    }

    pub(super) fn invalidate(&self) -> Option<CandidateBinding> {
        if let SlotBinding::Candidate(candidate) = &self.binding {
            let old = std::mem::replace(
                &mut *candidate.lock().unwrap_or_else(PoisonError::into_inner),
                CandidateBinding::Invalidated,
            );
            Some(old)
        } else {
            None
        }
    }

    pub(super) fn is_invalidated(&self) -> bool {
        let SlotBinding::Candidate(candidate) = &self.binding else {
            return false;
        };
        matches!(
            *candidate.lock().unwrap_or_else(PoisonError::into_inner),
            CandidateBinding::Invalidated
        )
    }

    pub(super) fn current_binding(&self) -> Result<TextureBinding, RenderError> {
        self.read_binding(Clone::clone)
    }

    pub(super) fn simple_sampling(&self) -> Result<bool, RenderError> {
        self.read_binding(|binding| binding.simple_sampling)
    }

    fn read_binding<T>(&self, inspect: impl Fn(&TextureBinding) -> T) -> Result<T, RenderError> {
        let read = |binding: &PublishedBinding| {
            inspect(
                &binding
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .binding,
            )
        };
        match &self.binding {
            SlotBinding::Published(binding) => Ok(read(binding)),
            SlotBinding::Candidate(candidate) => {
                match &*candidate.lock().unwrap_or_else(PoisonError::into_inner) {
                    CandidateBinding::Pending(binding) => Ok(inspect(binding)),
                    CandidateBinding::Published(binding) => Ok(read(binding)),
                    CandidateBinding::Invalidated => Err(RenderError::InvalidatedTextureCandidate),
                }
            }
        }
    }
}

fn replace_texture_binding(
    published: &Mutex<RegisteredBinding>,
    binding: TextureBinding,
) -> TextureBinding {
    let mut published = published.lock().unwrap_or_else(PoisonError::into_inner);
    #[cfg(not(feature = "vello"))]
    let revision = published.content_revision().wrapping_add(1);
    #[cfg(feature = "vello")]
    let revision = {
        let producer_revision = RegisteredBinding::producer_revision(&published.binding);
        let coalesced = binding
            .replaced_producer_write
            .as_ref()
            .is_some_and(|write| {
                published
                    .binding
                    .producer_revision
                    .as_ref()
                    .is_some_and(|producer| {
                        Arc::ptr_eq(producer, &write.revision)
                            && producer_revision != write.baseline
                    })
            });
        // The old view's same-batch redraw can already have advanced this slot.
        // Other slots still bound to that view observe the write through the producer.
        published
            .revision_at(producer_revision)
            .wrapping_add(u64::from(!coalesced))
    };
    std::mem::replace(&mut *published, RegisteredBinding::new(binding, revision)).binding
}
