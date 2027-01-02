//! Validated attachment keys and feature checks for the actual adapter and device.

use fret_render::{GpuBgImagePayload, GpuGradientPayload};
use wgpu::{
    CompareFunction, DepthBiasState, DownlevelFlags, Face, StencilFaceState, StencilState,
    TextureFormat, TextureFormatFeatureFlags as FormatFlags, TextureFormatFeatures,
    TextureUsages as Usage,
};

use super::backdrop::ROOT_CAPTURE_USAGE;
use super::pass_view::PassView;
use super::{RenderError, WgpuUiRenderer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Depth {
    format: TextureFormat,
    compare: CompareFunction,
    write: bool,
    bias: DepthBiasState,
    stencil_front: StencilFaceState,
    stencil_back: StencilFaceState,
    stencil_read: u32,
    stencil_write: u32,
}

/// A pipeline key that describes the caller's render attachments and raster state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PassTargetKey {
    color: TextureFormat,
    depth: Option<Depth>,
    cull: Option<Face>,
    samples: u32,
}

impl PassTargetKey {
    /// Creates a single-sampled target with a color attachment and no depth, stencil, or face culling.
    pub const fn new(color: TextureFormat) -> Self {
        Self {
            color,
            depth: None,
            cull: None,
            samples: 1,
        }
    }

    /// Returns the color attachment format.
    pub const fn color_format(self) -> TextureFormat {
        self.color
    }

    /// Returns the format of the depth or stencil attachment, if configured.
    pub const fn depth_format(self) -> Option<TextureFormat> {
        match self.depth {
            Some(depth) => Some(depth.format),
            None => None,
        }
    }

    /// Returns the configured depth comparison, if there is a depth or stencil attachment.
    pub const fn depth_compare(self) -> Option<CompareFunction> {
        match self.depth {
            Some(depth) => Some(depth.compare),
            None => None,
        }
    }

    /// Returns the face to cull, if culling is enabled.
    pub const fn cull_mode(self) -> Option<Face> {
        self.cull
    }

    /// Returns the sample count shared by the pass attachments.
    pub const fn sample_count(self) -> u32 {
        self.samples
    }

    /// Replaces the color format. Use [`WgpuUiRenderer::validate_target`] to check the result.
    #[must_use]
    pub const fn with_color_format(mut self, format: TextureFormat) -> Self {
        self.color = format;
        self
    }

    /// Enables an attachment with `LessEqual` comparison and depth writes off by default.
    #[must_use]
    pub const fn with_depth_format(mut self, format: TextureFormat) -> Self {
        self.depth = Some(match self.depth {
            Some(depth) => Depth { format, ..depth },
            None => Depth {
                format,
                compare: CompareFunction::LessEqual,
                write: false,
                bias: DepthBiasState {
                    constant: 0,
                    slope_scale: 0.0,
                    clamp: 0.0,
                },
                stencil_front: StencilFaceState::IGNORE,
                stencil_back: StencilFaceState::IGNORE,
                stencil_read: 0,
                stencil_write: 0,
            },
        });
        self
    }

    /// Sets the comparison for a previously configured depth attachment.
    #[must_use]
    pub const fn with_depth_compare(mut self, compare: CompareFunction) -> Self {
        if let Some(ref mut depth) = self.depth {
            depth.compare = compare;
        }
        self
    }

    /// Enables or disables depth writes for a previously configured depth attachment.
    #[must_use]
    pub const fn with_depth_write(mut self, write: bool) -> Self {
        if let Some(ref mut depth) = self.depth {
            depth.write = write;
        }
        self
    }

    /// Sets raster depth bias for a previously configured depth attachment.
    #[must_use]
    pub const fn with_depth_bias(mut self, bias: DepthBiasState) -> Self {
        if let Some(ref mut depth) = self.depth {
            depth.bias = bias;
        }
        self
    }

    /// Sets front and back stencil operations and eight-bit masks on the configured attachment.
    #[must_use]
    pub const fn with_stencil(mut self, stencil: StencilState) -> Self {
        if let Some(ref mut depth) = self.depth {
            depth.stencil_front = stencil.front;
            depth.stencil_back = stencil.back;
            depth.stencil_read = stencil.read_mask & 0xff;
            depth.stencil_write = stencil.write_mask & 0xff;
        }
        self
    }

    /// Selects face culling, or disables it with `None`.
    #[must_use]
    pub const fn with_cull_mode(mut self, cull: Option<Face>) -> Self {
        self.cull = cull;
        self
    }

    /// Selects 1, 2, 4, or 8 samples and validates the current attachments against `renderer`.
    pub fn with_sample_count(
        mut self,
        count: u32,
        renderer: &WgpuUiRenderer,
    ) -> Result<Self, RenderError> {
        self.samples = count;
        renderer.validate_target(self)?;
        Ok(self)
    }

    /// Complete native state for creating a compatible custom material pipeline.
    pub fn depth_stencil(self) -> Option<wgpu::DepthStencilState> {
        let depth = self.depth?;
        let has_depth = depth.format.has_depth_aspect();
        Some(wgpu::DepthStencilState {
            format: depth.format,
            depth_write_enabled: has_depth.then_some(depth.write),
            depth_compare: has_depth.then_some(depth.compare),
            bias: depth.bias,
            stencil: StencilState {
                front: depth.stencil_front,
                back: depth.stencil_back,
                read_mask: depth.stencil_read,
                write_mask: depth.stencil_write,
            },
        })
    }

    pub(super) fn with_read_only_depth_stencil(mut self) -> Self {
        if let Some(depth) = &mut self.depth {
            depth.write = false;
            depth.stencil_front = StencilFaceState {
                compare: depth.stencil_front.compare,
                ..StencilFaceState::IGNORE
            };
            depth.stencil_back = StencilFaceState {
                compare: depth.stencil_back.compare,
                ..StencilFaceState::IGNORE
            };
            depth.stencil_write = 0;
        }
        self
    }

    pub(super) fn writes_depth_stencil(self) -> bool {
        self.depth_stencil().is_some_and(|state| {
            !state.is_depth_read_only() || !state.is_stencil_read_only(self.cull)
        })
    }

    pub(super) const fn screen_depth(self) -> f32 {
        match self.depth_compare() {
            Some(CompareFunction::Greater | CompareFunction::GreaterEqual) => 1.0,
            _ => 0.0,
        }
    }
}

/// Explicit rendering capabilities and pass constraints for backdrop blur pre-passes.
/// Retains the renderer's adapter and enabled attachment features for format queries.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BackdropCapabilities {
    /// Whether the adapter and device support offscreen backdrop capture and blur.
    pub supported: bool,
    /// Backdrop capture requires a full-attachment, zero-origin viewport (narrower scissors are supported).
    pub requires_full_attachment_viewport: bool,
    /// Whether root backdrop capture can replay host `RenderSlot` callbacks.
    pub captures_render_slots: bool,
    /// Whether custom screen-space projection matrices are supported for backdrop passes.
    pub supports_custom_projection: bool,
    attachments: AttachmentSupport,
}

impl BackdropCapabilities {
    /// Returns whether `viewport` satisfies backdrop blur's full-attachment viewport requirement.
    pub fn supports_viewport(&self, attachment_size: [u32; 2], viewport: [f32; 6]) -> bool {
        self.supported
            && self.attachments.validate_size(attachment_size).is_ok()
            && viewport == PassView::full(attachment_size).viewport
    }

    /// Returns whether `target` supports root scene capture and backdrop prefix replay.
    pub fn supports_target(&self, target: PassTargetKey) -> bool {
        self.attachments
            .validate_backdrop_target(self.supported, target)
            .is_ok()
    }

    /// Checks the device, attachments and viewport for direct root scene capture.
    /// The actual pass still needs matching prepared dimensions and scissor, the screen projection,
    /// a compatible [`BackdropSource`](super::BackdropSource), compatible prefix replay materials,
    /// and sufficient [`GpuAdmissionLimits`](super::GpuAdmissionLimits).
    pub fn supports_pass(
        &self,
        target: PassTargetKey,
        attachment_size: [u32; 2],
        viewport: [f32; 6],
    ) -> bool {
        self.supports_viewport(attachment_size, viewport) && self.supports_target(target)
    }
}

pub(super) fn supports_backdrop_depth_stencil(depth: wgpu::DepthStencilState) -> bool {
    !depth.stencil.is_enabled()
        && !depth.bias.is_enabled()
        && matches!(
            depth.depth_compare,
            None | Some(
                wgpu::CompareFunction::LessEqual
                    | wgpu::CompareFunction::GreaterEqual
                    | wgpu::CompareFunction::Always
            )
        )
}

const BASELINE_STORAGE_BUFFERS: u32 = 2;
const INDEXED_PAINT_STORAGE_BUFFERS: u32 = 3;
const INDEXED_BG_IMAGE_SAMPLERS: u32 = 3;

fn effective_storage_buffers(limits: &wgpu::Limits) -> u32 {
    limits
        .max_storage_buffers_per_shader_stage
        .min(limits.max_storage_buffers_in_vertex_stage)
        .min(limits.max_storage_buffers_in_fragment_stage)
}

fn paint_support(limits: &wgpu::Limits, flags: DownlevelFlags) -> [bool; 3] {
    let storage_buffers = effective_storage_buffers(limits);
    let baseline = storage_buffers >= BASELINE_STORAGE_BUFFERS
        && limits.max_samplers_per_shader_stage >= 1
        && limits.max_sampled_textures_per_shader_stage >= 1
        && flags.contains(DownlevelFlags::VERTEX_STORAGE | DownlevelFlags::FRAGMENT_STORAGE);
    let binding_size = limits
        .max_storage_buffer_binding_size
        .min(limits.max_buffer_size);
    let gradients = baseline
        && storage_buffers >= INDEXED_PAINT_STORAGE_BUFFERS
        && limits.max_bind_groups >= 2
        && binding_size >= size_of::<GpuGradientPayload>() as u64;
    let images = gradients
        && limits.max_bind_groups >= 3
        && limits.max_samplers_per_shader_stage >= INDEXED_BG_IMAGE_SAMPLERS
        && binding_size >= size_of::<GpuBgImagePayload>() as u64;
    [baseline, gradients, images]
}

/// Device request for ordinary draws and optional indexed paint.
#[derive(Debug, Clone)]
#[must_use]
pub struct RendererRequirements {
    gradients: bool,
    bg_images: bool,
    anisotropic: bool,
    adapter_limits: Option<wgpu::Limits>,
    available: wgpu::Features,
    requested: wgpu::Features,
    native: bool,
}

impl RendererRequirements {
    /// Requests the two storage bindings used by ordinary draws.
    pub const fn baseline() -> Self {
        Self {
            gradients: false,
            bg_images: false,
            anisotropic: false,
            adapter_limits: None,
            available: wgpu::Features::empty(),
            requested: wgpu::Features::empty(),
            native: false,
        }
    }

    /// Requests WebGPU defaults clamped to every adapter limit, including alignments.
    pub fn for_adapter(adapter: &wgpu::Adapter) -> Self {
        Self {
            available: adapter.features(),
            ..Self::from_support(adapter.limits(), adapter.get_downlevel_capabilities().flags)
        }
    }

    /// Requests full adapter limits. Optional device features remain opt-in.
    pub fn native_for_adapter(adapter: &wgpu::Adapter) -> Self {
        Self {
            native: true,
            ..Self::for_adapter(adapter)
        }
    }

    /// Enables supported texture binding arrays and non-uniform indexing.
    pub fn with_bindless_textures(mut self) -> Self {
        if self
            .available
            .contains(wgpu::Features::TEXTURE_BINDING_ARRAY)
        {
            self.requested |= self.available & (wgpu::Features::TEXTURE_BINDING_ARRAY | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING);
        }
        self
    }

    /// Requests driver pipeline caching when advertised by this adapter.
    pub fn with_pipeline_cache(mut self) -> Self {
        self.requested |= self.available & wgpu::Features::PIPELINE_CACHE;
        self
    }

    /// Requests half precision shader arithmetic when available.
    pub fn with_shader_f16(mut self) -> Self {
        self.requested |= self.available & wgpu::Features::SHADER_F16;
        self
    }

    fn from_support(limits: wgpu::Limits, flags: DownlevelFlags) -> Self {
        let [_, gradients, bg_images] = paint_support(&limits, flags);
        Self {
            gradients,
            bg_images,
            anisotropic: flags.contains(DownlevelFlags::ANISOTROPIC_FILTERING),
            adapter_limits: Some(limits),
            ..Self::baseline()
        }
    }

    /// Requests indexed gradients. Disabling them also disables indexed background images.
    pub const fn with_indexed_gradients(mut self, enabled: bool) -> Self {
        self.gradients = enabled;
        if !enabled {
            self.bg_images = false;
        }
        self
    }

    /// Requests indexed background images, which also enable indexed gradients.
    pub const fn with_indexed_bg_images(mut self, enabled: bool) -> Self {
        self.bg_images = enabled;
        if enabled {
            self.gradients = true;
        }
        self
    }

    /// Requires anisotropy when checking adapter downlevel flags. In wgpu this
    /// sampler capability has no corresponding device feature bit.
    pub const fn with_anisotropic_filtering(mut self, enabled: bool) -> Self {
        self.anisotropic = enabled;
        self
    }

    /// Adapter flags to check separately from the device descriptor.
    pub fn required_downlevel_flags(&self) -> DownlevelFlags {
        let mut flags = DownlevelFlags::VERTEX_STORAGE | DownlevelFlags::FRAGMENT_STORAGE;
        flags.set(DownlevelFlags::ANISOTROPIC_FILTERING, self.anisotropic);
        flags
    }

    /// Returns selected device limits. The explicit baseline minimizes storage bindings.
    pub fn required_limits(&self) -> wgpu::Limits {
        if let Some(cap) = &self.adapter_limits {
            if self.native {
                return cap.clone();
            }
            let mut limits = wgpu::Limits::defaults().or_worse_values_from(cap);
            if self
                .requested
                .contains(wgpu::Features::TEXTURE_BINDING_ARRAY)
            {
                limits.max_binding_array_elements_per_shader_stage =
                    cap.max_binding_array_elements_per_shader_stage;
            }
            return limits;
        }
        let mut limits = wgpu::Limits::downlevel_defaults();
        let storage_buffers = if self.gradients {
            INDEXED_PAINT_STORAGE_BUFFERS
        } else {
            BASELINE_STORAGE_BUFFERS
        };
        limits.max_storage_buffers_per_shader_stage = storage_buffers;
        limits.max_storage_buffers_in_vertex_stage = storage_buffers;
        limits.max_storage_buffers_in_fragment_stage = storage_buffers;
        if self.bg_images {
            limits.max_samplers_per_shader_stage = limits
                .max_samplers_per_shader_stage
                .max(INDEXED_BG_IMAGE_SAMPLERS);
        }
        limits
    }

    /// Enabled, supported opt-in features.
    pub const fn required_features(&self) -> wgpu::Features {
        self.requested
    }
}

pub(super) fn validate_device(
    limits: &wgpu::Limits,
    flags: DownlevelFlags,
) -> Result<(), RenderError> {
    for (met, reason) in [
        (
            flags.contains(DownlevelFlags::VERTEX_STORAGE),
            "VERTEX_STORAGE is unavailable",
        ),
        (
            flags.contains(DownlevelFlags::FRAGMENT_STORAGE),
            "FRAGMENT_STORAGE is unavailable",
        ),
        (
            effective_storage_buffers(limits) >= BASELINE_STORAGE_BUFFERS,
            "two storage buffers per shader stage are required",
        ),
        (
            limits.max_samplers_per_shader_stage >= 1
                && limits.max_sampled_textures_per_shader_stage >= 1,
            "a sampler and sampled texture are required",
        ),
        (limits.max_bind_groups >= 4, "four bind groups are required"),
        (
            limits.max_dynamic_uniform_buffers_per_pipeline_layout >= 1
                && limits.max_uniform_buffers_per_shader_stage >= 1,
            "a dynamic uniform buffer is required",
        ),
        (
            limits.max_uniform_buffer_binding_size >= super::uniforms::binding_size().get(),
            "uniform binding is too small for globals",
        ),
        (
            limits
                .max_storage_buffer_binding_size
                .min(limits.max_buffer_size)
                >= size_of::<super::clip::GpuClip>() as u64,
            "storage binding is too small for clips",
        ),
    ] {
        if !met {
            return Err(RenderError::UnsupportedDevice(reason));
        }
    }
    Ok(())
}

/// Features verified for the adapter used to create the renderer's device.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RendererCapabilities {
    /// Device limit for bind groups.
    pub max_bind_groups: u32,
    /// Device limit for storage buffers per shader stage.
    pub max_storage_buffers_per_shader_stage: u32,
    /// Device limit for sampled textures per shader stage.
    pub max_sampled_textures_per_shader_stage: u32,
    /// Device limit for texture dimension 2d.
    pub max_texture_dimension_2d: u32,
    /// Device limit for texture array layers.
    pub max_texture_array_layers: u32,
    /// Whether the device enabled texture binding array.
    pub texture_binding_array: bool,
    /// Whether the device enabled shader f16.
    pub shader_f16: bool,
    /// Whether the device enabled immediates.
    pub immediates: bool,
    /// Whether the device enabled pipeline cache.
    pub pipeline_cache: bool,
    /// Adapter hint for tile-local attachments.
    pub transient_saves_memory: Option<bool>,
    /// Whether the baseline storage and texture sampling requirements are met.
    pub storage_buffers: bool,
    /// Whether this device can bind indexed gradient payloads.
    pub indexed_gradients: bool,
    /// Whether this device can bind indexed images and both sampling modes.
    pub indexed_bg_images: bool,
    /// Whether the device can use anisotropic filtering for external textures.
    pub anisotropic_filtering: bool,
    /// Blendable, filterable half-float color attachments.
    pub rgba16float: bool,
    /// A blendable, filterable isolation attachment, with sRGB fallback.
    pub isolated_layer_format: Option<TextureFormat>,
    /// The offscreen linear filter and sampled scene capture are supported.
    pub backdrop: bool,
    attachments: AttachmentSupport,
}

impl RendererCapabilities {
    pub(super) fn supports_linear_sdr(&self) -> bool {
        let features = self.attachments.format_features(TextureFormat::Rgba8Unorm);
        features
            .allowed_usages
            .contains(Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING)
            && features.flags.contains(FormatFlags::BLENDABLE)
    }

    /// Returns the explicit pass and feature constraints for backdrop blur on this renderer.
    pub fn backdrop_capabilities(&self) -> BackdropCapabilities {
        BackdropCapabilities {
            supported: self.backdrop,
            requires_full_attachment_viewport: true,
            captures_render_slots: self.backdrop,
            supports_custom_projection: false,
            attachments: self.attachments.clone(),
        }
    }

    /// Probes rendering capabilities using an existing device and its originating adapter.
    pub fn for_device(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Self {
        let limits = device.limits();
        let attachments = AttachmentSupport {
            adapter: adapter.clone(),
            enabled: device.features(),
            downlevel: adapter.get_downlevel_capabilities().flags,
            max_dimension: limits.max_texture_dimension_2d,
            guaranteed_formats: adapter.get_info().backend == wgpu::Backend::Noop
                && !device
                    .features()
                    .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES),
        };
        let [storage_buffers, indexed_gradients, indexed_bg_images] =
            paint_support(&limits, attachments.downlevel);
        let supports = |format| {
            let features = attachments.format_features(format);
            features
                .flags
                .contains(FormatFlags::BLENDABLE | FormatFlags::FILTERABLE)
                && features
                    .allowed_usages
                    .contains(Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING | Usage::COPY_SRC)
        };
        let rgba16float = supports(TextureFormat::Rgba16Float);
        let isolated_layer_format = if rgba16float {
            Some(TextureFormat::Rgba16Float)
        } else {
            supports(TextureFormat::Rgba8UnormSrgb).then_some(TextureFormat::Rgba8UnormSrgb)
        };
        Self {
            storage_buffers,
            indexed_gradients,
            indexed_bg_images,
            anisotropic_filtering: attachments
                .downlevel
                .contains(DownlevelFlags::ANISOTROPIC_FILTERING),
            rgba16float,
            isolated_layer_format,
            max_bind_groups: limits.max_bind_groups,
            max_storage_buffers_per_shader_stage: limits.max_storage_buffers_per_shader_stage,
            max_sampled_textures_per_shader_stage: limits.max_sampled_textures_per_shader_stage,
            max_texture_dimension_2d: limits.max_texture_dimension_2d,
            max_texture_array_layers: limits.max_texture_array_layers,
            texture_binding_array: attachments
                .enabled
                .contains(wgpu::Features::TEXTURE_BINDING_ARRAY),
            shader_f16: attachments.enabled.contains(wgpu::Features::SHADER_F16),
            immediates: attachments.enabled.contains(wgpu::Features::IMMEDIATES),
            pipeline_cache: attachments.enabled.contains(wgpu::Features::PIPELINE_CACHE),
            transient_saves_memory: adapter.get_info().transient_saves_memory,
            backdrop: storage_buffers
                && rgba16float
                && limits.max_sampled_textures_per_shader_stage >= 4
                && limits.max_uniform_buffers_per_shader_stage >= 2,
            attachments,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AttachmentSupport {
    adapter: wgpu::Adapter,
    enabled: wgpu::Features,
    downlevel: DownlevelFlags,
    max_dimension: u32,
    guaranteed_formats: bool,
}

impl AttachmentSupport {
    fn format_features(&self, format: TextureFormat) -> TextureFormatFeatures {
        if self.guaranteed_formats {
            return format.guaranteed_format_features(self.enabled);
        }
        restrict_format_features(
            format,
            self.adapter.get_texture_format_features(format),
            self.enabled,
            self.downlevel,
        )
    }

    fn validate_size(&self, size: [u32; 2]) -> Result<(), RenderError> {
        if size
            .into_iter()
            .all(|size| (1..=self.max_dimension).contains(&size))
        {
            Ok(())
        } else {
            Err(RenderError::InvalidAttachmentExtent)
        }
    }

    fn validate_target(
        &self,
        target: PassTargetKey,
        color: TextureFormatFeatures,
    ) -> Result<(), RenderError> {
        if !color.allowed_usages.contains(Usage::RENDER_ATTACHMENT)
            || !color.flags.contains(FormatFlags::BLENDABLE)
        {
            return Err(RenderError::UnsupportedColorFormat(target.color_format()));
        }
        let depth_flags = if let Some(depth) = target.depth_stencil() {
            let features = self.format_features(depth.format);
            if !depth.format.is_depth_stencil_format()
                || !features.allowed_usages.contains(Usage::RENDER_ATTACHMENT)
                || (!depth.format.has_stencil_aspect() && depth.stencil.is_enabled())
                || (!depth.format.has_depth_aspect() && depth.bias.is_enabled())
                || !depth.bias.slope_scale.is_finite()
                || !depth.bias.clamp.is_finite()
                || (depth.bias.clamp != 0.0
                    && !self.downlevel.contains(DownlevelFlags::DEPTH_BIAS_CLAMP))
            {
                return Err(RenderError::InvalidDepthStencil);
            }
            Some(features.flags)
        } else {
            None
        };
        validate_sample_count(target.sample_count(), color.flags, depth_flags)
    }

    fn validate_backdrop_target(
        &self,
        supported: bool,
        target: PassTargetKey,
    ) -> Result<(), RenderError> {
        if !supported {
            return Err(RenderError::UnsupportedBackdropTarget);
        }
        let color = self.format_features(target.color_format());
        if !supports_root_capture(color) {
            return Err(RenderError::UnsupportedBackdropTarget);
        }
        if target
            .depth_stencil()
            .is_some_and(|depth| !supports_backdrop_depth_stencil(depth))
        {
            return Err(RenderError::UnsupportedBackdropDepthStencil);
        }
        self.validate_target(target, color)
    }
}

fn supports_root_capture(color: TextureFormatFeatures) -> bool {
    color
        .flags
        .contains(FormatFlags::FILTERABLE | FormatFlags::BLENDABLE)
        && color.allowed_usages.contains(ROOT_CAPTURE_USAGE)
}

fn restrict_format_features(
    format: TextureFormat,
    mut supported: wgpu::TextureFormatFeatures,
    enabled: wgpu::Features,
    downlevel: wgpu::DownlevelFlags,
) -> wgpu::TextureFormatFeatures {
    use wgpu::{DownlevelFlags, Features, TextureFormatFeatureFlags as Flags};

    if !enabled.contains(format.required_features()) {
        return wgpu::TextureFormatFeatures {
            allowed_usages: wgpu::TextureUsages::empty(),
            flags: Flags::empty(),
        };
    }
    if !enabled.contains(Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
        && downlevel.contains(DownlevelFlags::WEBGPU_TEXTURE_FORMAT_SUPPORT)
    {
        let guaranteed = format.guaranteed_format_features(enabled);
        supported.allowed_usages &= guaranteed.allowed_usages;
        supported.flags &= guaranteed.flags;
    }
    if matches!(
        format,
        TextureFormat::R32Float | TextureFormat::Rg32Float | TextureFormat::Rgba32Float
    ) && !enabled.contains(Features::FLOAT32_FILTERABLE)
    {
        supported.flags.remove(Flags::FILTERABLE);
    }
    supported
}

fn validate_sample_count(
    count: u32,
    color: FormatFlags,
    depth: Option<FormatFlags>,
) -> Result<(), RenderError> {
    if matches!(count, 1 | 2 | 4 | 8)
        && color.sample_count_supported(count)
        && depth.is_none_or(|flags| flags.sample_count_supported(count))
    {
        Ok(())
    } else {
        Err(RenderError::UnsupportedSampleCount(count))
    }
}

impl WgpuUiRenderer {
    /// WebGPU defaults. Prefer [RendererRequirements::for_adapter] on constrained adapters.
    pub fn required_limits() -> wgpu::Limits {
        wgpu::Limits::defaults()
    }

    /// Returns the mandatory wgpu device feature flags. The baseline requires none.
    pub const fn required_features() -> wgpu::Features {
        RendererRequirements::baseline().required_features()
    }

    /// Returns the verified capabilities of this renderer's adapter and device.
    pub fn capabilities(&self) -> RendererCapabilities {
        self.capabilities.clone()
    }

    /// Returns the explicit pass and feature constraints for backdrop blur on this renderer.
    pub fn backdrop_capabilities(&self) -> BackdropCapabilities {
        self.capabilities.backdrop_capabilities()
    }

    /// Returns the target key for material pipelines drawn inside isolated layers, if supported.
    pub fn isolated_layer_target(&self) -> Option<PassTargetKey> {
        self.capabilities
            .isolated_layer_format
            .map(PassTargetKey::new)
    }

    /// Returns the isolated-layer target key that preparation selects for `target`, `config`,
    /// and `default_transfer` (matching [`super::UiPassState::set_glyph_display_transfer`]).
    pub fn isolated_layer_target_for_config(
        &self,
        target: PassTargetKey,
        config: &super::PrepareConfig<'_>,
        default_transfer: fret_render::ColorTransfer,
    ) -> Option<PassTargetKey> {
        self.isolated_layer_target_for_style(target, config.frame_style(), default_transfer)
    }

    pub(super) fn isolated_layer_target_for_style(
        &self,
        target: PassTargetKey,
        style: super::prepare::FrameStyle,
        default_transfer: fret_render::ColorTransfer,
    ) -> Option<PassTargetKey> {
        let sdr = style.prefer_sdr_layers
            && style.transfer.unwrap_or(default_transfer) != fret_render::ColorTransfer::Linear
            && !matches!(
                target.color_format(),
                TextureFormat::Rgba16Float
                    | TextureFormat::Rgba32Float
                    | TextureFormat::Rgb10a2Unorm
            );
        self.isolated_layer_target().map(|key| {
            if sdr {
                PassTargetKey::new(TextureFormat::Rgba8UnormSrgb)
            } else {
                key
            }
        })
    }

    pub(super) fn batch_target(
        &self,
        root: PassTargetKey,
        layer_target: Option<PassTargetKey>,
        scope: u32,
    ) -> Result<PassTargetKey, RenderError> {
        if scope == 0 {
            Ok(root)
        } else {
            layer_target.ok_or(RenderError::UnsupportedLayerTarget)
        }
    }

    pub(super) fn validate_attachment_size(&self, size: [u32; 2]) -> Result<(), RenderError> {
        self.capabilities.attachments.validate_size(size)
    }

    pub(super) fn validate_backdrop_target(
        &self,
        target: PassTargetKey,
    ) -> Result<(), RenderError> {
        self.capabilities
            .attachments
            .validate_backdrop_target(self.capabilities.backdrop, target)
    }

    /// Checks attachment formats and pipeline options before creating a material pipeline.
    pub fn validate_target(&self, target: PassTargetKey) -> Result<(), RenderError> {
        let attachments = &self.capabilities.attachments;
        attachments.validate_target(target, attachments.format_features(target.color_format()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::{DownlevelFlags, Features, TextureFormatFeatureFlags as Flags, TextureUsages};

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn disabling_gradients_clears_dependent_image_requirements() {
        let (adapter, _, _) = super::super::noop_device();
        let request = RendererRequirements::for_adapter(&adapter);
        assert!(request.bg_images);
        let request = request.with_indexed_gradients(false);
        assert!(!request.bg_images);
        assert_eq!(
            request
                .required_limits()
                .max_storage_buffers_per_shader_stage,
            wgpu::Limits::defaults().max_storage_buffers_per_shader_stage
        );
        let request = request
            .with_indexed_bg_images(true)
            .with_indexed_bg_images(false);
        assert!(request.gradients);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn devices_without_texture_sampling_fail_before_layout_creation() {
        for (samplers, textures) in [(0, 1), (1, 0)] {
            let (adapter, device, _) = super::super::noop_device_with_limits(wgpu::Limits {
                max_samplers_per_shader_stage: samplers,
                max_sampled_textures_per_shader_stage: textures,
                ..Default::default()
            });
            assert!(!RendererCapabilities::for_device(&adapter, &device).storage_buffers);
            assert!(matches!(
                WgpuUiRenderer::new(&device, &adapter),
                Err(RenderError::UnsupportedDevice(_))
            ));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn constrained_devices_construct_renderers_with_their_actual_paint_tier() {
        for (storage, colors) in [(3, 3), (2, 4)] {
            let (adapter, device, _) = super::super::noop_device_with_limits(wgpu::Limits {
                max_storage_buffers_per_shader_stage: storage,
                max_storage_buffers_in_vertex_stage: storage,
                max_storage_buffers_in_fragment_stage: storage,
                max_color_attachments: colors,
                max_texture_dimension_2d: 4096,
                max_bind_groups: 4,
                ..Default::default()
            });
            let caps = RendererCapabilities::for_device(&adapter, &device);
            assert!(caps.storage_buffers);
            assert_eq!(caps.max_storage_buffers_per_shader_stage, storage);
            assert_eq!(caps.max_texture_dimension_2d, 4096);
            assert_eq!(
                (caps.indexed_gradients, caps.indexed_bg_images),
                (storage == 3, storage == 3)
            );
            let renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
            assert_eq!(renderer.capabilities(), caps);
        }
    }

    #[test]
    fn adapter_limit_profiles() {
        let flags = DownlevelFlags::VERTEX_STORAGE | DownlevelFlags::FRAGMENT_STORAGE;
        for (groups, storage, colors, dimension, vertex, native) in [
            (4, 8, 8, 8192, true, false),
            (4, 3, 3, 4096, true, false),
            (4, 2, 4, 4096, true, false),
            (4, 2, 4, 4096, false, false),
            (8, 16, 8, 16384, true, true),
        ] {
            let cap = wgpu::Limits {
                max_bind_groups: groups,
                max_storage_buffers_per_shader_stage: storage,
                max_storage_buffers_in_vertex_stage: storage,
                max_storage_buffers_in_fragment_stage: storage,
                max_color_attachments: colors,
                max_texture_dimension_2d: dimension,
                ..Default::default()
            };
            let mut supported = flags;
            supported.set(DownlevelFlags::VERTEX_STORAGE, vertex);
            let mut req = RendererRequirements::from_support(cap.clone(), supported);
            assert!(req.required_limits().check_limits(&cap));
            if native {
                assert_eq!(req.required_limits(), wgpu::Limits::defaults());
                req.native = true;
                req.available = Features::TEXTURE_BINDING_ARRAY
                    | Features::PIPELINE_CACHE
                    | Features::SHADER_F16;
            }
            let req = req
                .with_bindless_textures()
                .with_pipeline_cache()
                .with_shader_f16();
            assert_eq!(req.required_features(), req.available);
            let limits = req.required_limits();
            if vertex {
                validate_device(&limits, supported).unwrap();
                assert_eq!(limits, cap);
                assert_eq!(
                    paint_support(&limits, supported),
                    [true, storage >= 3, storage >= 3]
                );
            } else {
                assert!(
                    matches!(validate_device(&limits, supported), Err(RenderError::UnsupportedDevice(reason)) if reason.contains("VERTEX_STORAGE"))
                );
            }
        }
    }

    #[test]
    fn indexed_paint_requires_room_for_each_group_and_payload() {
        let row = size_of::<GpuGradientPayload>() as u64;
        for (groups, bytes, expected) in [
            (1, row, [true, false, false]),
            (2, row, [true, true, false]),
            (3, row - 1, [true, false, false]),
            (3, row, [true, true, true]),
        ] {
            let limits = wgpu::Limits {
                max_bind_groups: groups,
                max_storage_buffer_binding_size: bytes,
                ..Default::default()
            };
            assert_eq!(paint_support(&limits, DownlevelFlags::all()), expected);
        }
    }

    #[test]
    fn adapter_tiers_obey_storage_sampler_and_alignment_limits() {
        let flags = DownlevelFlags::VERTEX_STORAGE | DownlevelFlags::FRAGMENT_STORAGE;
        for (storage, samplers, expected) in [
            (1, 1, [false, false, false]),
            (2, 8, [true, false, false]),
            (3, 2, [true, true, false]),
            (8, 3, [true, true, true]),
        ] {
            let cap = wgpu::Limits {
                max_storage_buffers_per_shader_stage: storage,
                max_storage_buffers_in_vertex_stage: storage,
                max_storage_buffers_in_fragment_stage: storage,
                max_samplers_per_shader_stage: samplers,
                max_texture_dimension_2d: 1024,
                min_uniform_buffer_offset_alignment: 512,
                ..Default::default()
            };
            let request = RendererRequirements::from_support(cap.clone(), flags);
            let limits = request.required_limits();
            assert!(limits.check_limits(&cap));
            assert_eq!(paint_support(&limits, flags), expected);
            assert_eq!(
                paint_support(&limits, DownlevelFlags::VERTEX_STORAGE),
                [false; 3]
            );
            assert!(
                request
                    .with_indexed_bg_images(true)
                    .required_limits()
                    .check_limits(&cap)
            );
        }
    }

    #[test]
    fn sample_count_matches_every_attachment_and_rejects_out_of_contract_counts() {
        let both = Flags::MULTISAMPLE_X2 | Flags::MULTISAMPLE_X4 | Flags::MULTISAMPLE_X8;
        for (count, flag) in [
            (2, Flags::MULTISAMPLE_X2),
            (4, Flags::MULTISAMPLE_X4),
            (8, Flags::MULTISAMPLE_X8),
        ] {
            assert!(validate_sample_count(count, flag, None).is_ok());
            assert!(validate_sample_count(count, both, Some(flag)).is_ok());
            for (color, depth) in [(both - flag, Some(flag)), (flag, Some(both - flag))] {
                assert!(matches!(
                    validate_sample_count(count, color, depth),
                    Err(RenderError::UnsupportedSampleCount(value)) if value == count
                ));
            }
        }
        assert!(validate_sample_count(1, Flags::empty(), Some(Flags::empty())).is_ok());
        for count in [0, 3, 16, u32::MAX] {
            assert!(matches!(
                validate_sample_count(count, Flags::all(), Some(Flags::all())),
                Err(RenderError::UnsupportedSampleCount(value)) if value == count
            ));
        }
    }

    #[test]
    fn sample_counts_require_hardware_support_and_device_enablement() {
        let hardware = wgpu::TextureFormatFeatures {
            allowed_usages: TextureUsages::RENDER_ATTACHMENT,
            flags: Flags::MULTISAMPLE_X2 | Flags::MULTISAMPLE_X8,
        };
        let webgpu = DownlevelFlags::WEBGPU_TEXTURE_FORMAT_SUPPORT;
        let native = Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
        for format in [TextureFormat::Rgba8Unorm, TextureFormat::Depth32Float] {
            for (enabled, downlevel, expected) in [
                (Features::empty(), webgpu, &[1][..]),
                (native, webgpu, &[1, 2, 8][..]),
                (Features::empty(), DownlevelFlags::empty(), &[1, 2, 8][..]),
            ] {
                let features = restrict_format_features(format, hardware, enabled, downlevel);
                assert_eq!(features.flags.supported_sample_counts(), expected);
            }
        }
        let unsupported_format = restrict_format_features(
            TextureFormat::Depth32FloatStencil8,
            hardware,
            native,
            webgpu,
        );
        assert!(unsupported_format.allowed_usages.is_empty());
    }

    #[test]
    fn root_capture_requires_filterability_and_every_scratch_usage() {
        let hardware = wgpu::TextureFormatFeatures {
            allowed_usages: ROOT_CAPTURE_USAGE,
            flags: Flags::BLENDABLE | Flags::FILTERABLE,
        };
        let format = TextureFormat::R32Float;
        let blendable = restrict_format_features(
            format,
            hardware,
            Features::FLOAT32_BLENDABLE,
            DownlevelFlags::WEBGPU_TEXTURE_FORMAT_SUPPORT,
        );
        assert!(blendable.flags.contains(Flags::BLENDABLE));
        assert!(!supports_root_capture(blendable));
        assert!(supports_root_capture(restrict_format_features(
            format,
            hardware,
            Features::FLOAT32_BLENDABLE | Features::FLOAT32_FILTERABLE,
            DownlevelFlags::WEBGPU_TEXTURE_FORMAT_SUPPORT,
        )));
        for usage in [
            Usage::RENDER_ATTACHMENT,
            Usage::TEXTURE_BINDING,
            Usage::COPY_SRC,
            Usage::COPY_DST,
        ] {
            assert!(!supports_root_capture(TextureFormatFeatures {
                allowed_usages: ROOT_CAPTURE_USAGE - usage,
                ..hardware
            }));
        }
    }
}
