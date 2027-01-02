//! Static GPU capture labels and balanced debug scopes for Fret renderers and hosts.

use std::ops::{Deref, DerefMut};

macro_rules! gpu_labels {
    ($( $(#[$doc:meta])* $name:ident = $value:literal; )*) => {
        $( $(#[$doc])* pub const $name: &str = $value; )*

        /// Returns every label in the canonical GPU capture registry.
        pub fn all_gpu_labels() -> &'static [&'static str] {
            &[$($name),*]
        }
    };
}

gpu_labels! {
    // Debug groups
    /// Native host frame encoding group.
    GROUP_HOST_FRAME = "fret.host.frame";
    /// Native host frame upload encoding group.
    GROUP_HOST_UPLOAD = "fret.host.upload";
    /// UI prepass encoding group.
    GROUP_WGPU_PREPASS = "fret.wgpu.prepass";
    /// Isolated layer prepass group.
    GROUP_WGPU_LAYERS = "fret.wgpu.layers";
    /// Backdrop capture and filter group.
    GROUP_WGPU_BACKDROP = "fret.wgpu.backdrop";
    /// Main UI draw group.
    GROUP_WGPU_MAIN_PASS = "fret.wgpu.main_pass";
    /// Vello output resolve group.
    GROUP_WGPU_VELLO = "fret.wgpu.vello";
    /// UI draws in a Bevy-owned pass.
    GROUP_BEVY_UI_PASS = "fret.bevy.ui_pass";

    // Transition markers
    /// Transition to compositing isolated layers.
    MARKER_LAYER_COMPOSITE = "fret.wgpu.layer.composite";
    /// Transition to capturing the scene or a backdrop snapshot.
    MARKER_BACKDROP_CAPTURE = "fret.wgpu.backdrop.capture";
    /// Transition to a backdrop filter pass.
    MARKER_BACKDROP_FILTER = "fret.wgpu.backdrop.filter";
    /// Transition to compositing a filtered backdrop.
    MARKER_BACKDROP_COMPOSITE = "fret.wgpu.backdrop.composite";
    /// Transition to drawing quads.
    MARKER_DRAW_QUADS = "fret.wgpu.draw.quads";
    /// Transition to drawing glyphs or icons.
    MARKER_DRAW_GLYPHS = "fret.wgpu.draw.glyphs";
    /// Transition to drawing sprites or external images.
    MARKER_DRAW_SPRITES = "fret.wgpu.draw.sprites";
    /// Transition to drawing custom materials.
    MARKER_DRAW_MATERIAL = "fret.wgpu.draw.material";
    /// Transition to a caller-owned render slot.
    MARKER_DRAW_SLOT = "fret.wgpu.draw.slot";
    /// Vello output resolve or mip generation.
    MARKER_VELLO_COMPOSITE = "fret.wgpu.vello.composite";

    // Encoders, passes, and presentation
    /// Native host frame command encoder.
    ENCODER_HOST_FRAME = "fret.host.frame.encoder";
    /// Native surface output view.
    VIEW_HOST_SURFACE = "fret.host.surface.view";
    /// Native surface clear when no UI frame is admitted.
    PASS_HOST_CLEAR = "fret.host.clear.pass";
    /// Native surface UI composition pass.
    PASS_HOST_MAIN = "fret.host.main.pass";
    /// Native surface presentation encoding pass.
    PASS_HOST_PRESENT = "fret.host.present.pass";
    /// Command encoder for a Bevy Fret render node.
    ENCODER_BEVY_FRAME = "fret.bevy.frame.encoder";
    /// Caller-created Bevy Fret render pass.
    PASS_BEVY_UI = "fret.bevy.ui.pass";
    /// Caller-created Bevy Fret render target view.
    VIEW_BEVY_TARGET = "fret.bevy.target.view";
    /// Renderer-owned UI composition pass.
    PASS_WGPU_MAIN = "fret.wgpu.main.pass";
    /// Renderer-owned SDR output conversion pass.
    PASS_WGPU_PRESENT = "fret.wgpu.present.pass";
    /// Renderer-owned view of the supplied output texture.
    VIEW_WGPU_OUTPUT = "fret.wgpu.output.view";
    /// Cropped isolated layer or backdrop-prefix render pass.
    PASS_LAYER_PREPASS = "fret.wgpu.layer.pass";
    /// Linear SDR composition texture.
    TEXTURE_PRESENT_LINEAR = "fret.wgpu.presentation.texture";
    /// Linear SDR composition view.
    VIEW_PRESENT_LINEAR = "fret.wgpu.presentation.view";
    /// Linear composition source binding.
    BIND_GROUP_PRESENT_SOURCE = "fret.wgpu.presentation.binding";
    /// Layout for the linear composition source.
    BIND_GROUP_LAYOUT_PRESENT_SOURCE = "fret.wgpu.presentation.bind_layout";
    /// SDR presentation blit pipeline layout.
    PIPELINE_LAYOUT_PRESENT = "fret.wgpu.presentation.pipeline_layout";
    /// SDR presentation and transfer conversion pipeline.
    PIPELINE_PRESENT = "fret.wgpu.presentation.pipeline";

    // Buffers, textures, and views
    /// Reusable mapped staging buffer.
    BUFFER_STAGING_CHUNK = "fret.wgpu.staging.chunk";
    /// Mapped buffer for a dedicated staging upload.
    BUFFER_STAGING_ONE_SHOT = "fret.wgpu.staging.one_shot";
    /// Dynamic frame uniform buffer.
    BUFFER_UNIFORM_RING = "fret.wgpu.uniform.ring";
    /// Mapped RGBA8 readback buffer.
    BUFFER_RGBA8_READBACK = "fret.wgpu.readback.rgba8";
    /// Glyph atlas page texture.
    TEXTURE_ATLAS_PAGE = "fret.wgpu.atlas.page";
    /// Sampling view of a glyph atlas page.
    VIEW_ATLAS_PAGE = "fret.wgpu.atlas.view";
    /// Uploaded sprite texture.
    TEXTURE_SPRITE = "fret.wgpu.sprite.texture";
    /// Sampling view of an uploaded sprite.
    VIEW_SPRITE = "fret.wgpu.sprite.view";
    /// Isolated layer color attachment.
    TEXTURE_LAYER_DESTINATION = "fret.wgpu.layer.destination";
    /// View of a layer's previously painted destination crop.
    VIEW_LAYER_DESTINATION = "fret.wgpu.layer.destination_view";
    /// Isolated layer color attachment.
    TEXTURE_LAYER_COLOR = "fret.wgpu.layer.texture";
    /// Isolated layer color view.
    VIEW_LAYER_COLOR = "fret.wgpu.layer.view";
    /// Scene-backed layer coverage attachment.
    TEXTURE_LAYER_COVERAGE = "fret.wgpu.layer.coverage_texture";
    /// Scene-backed layer coverage view.
    VIEW_LAYER_COVERAGE = "fret.wgpu.layer.coverage_view";
    /// Scene-backed layer underlay texture.
    TEXTURE_LAYER_UNDERLAY = "fret.wgpu.layer.underlay_texture";
    /// Scene-backed layer underlay view.
    VIEW_LAYER_UNDERLAY = "fret.wgpu.layer.underlay_view";

    // Shared frame and image resources
    /// Frame globals and storage binding layout.
    BIND_GROUP_LAYOUT_FRAME = "fret.wgpu.frame.bind_layout";
    /// Frame globals and storage binding.
    BIND_GROUP_FRAME = "fret.wgpu.frame.binding";
    /// Draw instance storage buffer.
    BUFFER_FRAME_INSTANCES = "fret.wgpu.frame.instances";
    /// Clip storage buffer.
    BUFFER_FRAME_CLIPS = "fret.wgpu.frame.clips";
    /// Sampled texture binding layout.
    BIND_GROUP_LAYOUT_TEXTURE = "fret.wgpu.texture.bind_layout";
    /// Sampled texture binding.
    BIND_GROUP_TEXTURE = "fret.wgpu.texture.binding";
    /// Sampler for atlas or image textures.
    SAMPLER_TEXTURE = "fret.wgpu.texture.sampler";
    /// Image sampler parameter buffer.
    BUFFER_IMAGE_SAMPLER = "fret.wgpu.image.sampler_params";
    /// Sampled image and sampler parameter binding.
    BIND_GROUP_IMAGE = "fret.wgpu.image.binding";
    /// Default sampling view for a caller-owned external texture.
    VIEW_EXTERNAL_TEXTURE = "fret.wgpu.external.view";

    // Built-in draws
    /// Solid raster glyph shader.
    SHADER_SIMPLE_GLYPH = "fret.wgpu.glyph.simple_shader";
    /// Distance field glyph shader module.
    SHADER_DISTANCE_GLYPH = "fret.wgpu.glyph.distance_shader";
    /// Decorated quad shader module.
    SHADER_QUAD = "fret.wgpu.quad.shader";
    /// Shared batched custom quad-material shader module.
    SHADER_QUAD_MATERIAL = "fret.wgpu.quad_material.shader";
    /// Built-in sprite shader module.
    SHADER_SPRITE = "fret.wgpu.sprite.shader";
    /// Built-in glyph shader module.
    SHADER_GLYPH = "fret.wgpu.glyph.shader";
    /// Built-in external texture shader module.
    SHADER_EXTERNAL = "fret.wgpu.external.shader";
    /// Built-in quad pipeline layout.
    PIPELINE_LAYOUT_QUAD = "fret.wgpu.quad.pipeline_layout";
    /// Shared batched custom quad-material pipeline layout.
    PIPELINE_LAYOUT_QUAD_MATERIAL = "fret.wgpu.quad_material.pipeline_layout";
    /// Built-in sprite pipeline layout.
    PIPELINE_LAYOUT_SPRITE = "fret.wgpu.sprite.pipeline_layout";
    /// Built-in glyph pipeline layout.
    PIPELINE_LAYOUT_GLYPH = "fret.wgpu.glyph.pipeline_layout";
    /// Built-in external texture pipeline layout.
    PIPELINE_LAYOUT_EXTERNAL = "fret.wgpu.external.pipeline_layout";
    /// Distance-field glyph pipeline layout.
    PIPELINE_LAYOUT_DISTANCE_GLYPH = "fret.wgpu.glyph.distance_layout";
    /// Built-in quad pipeline.
    PIPELINE_QUAD = "fret.wgpu.quad.pipeline";
    /// Shared batched custom quad-material pipeline.
    PIPELINE_QUAD_MATERIAL = "fret.wgpu.quad_material.pipeline";
    /// Fast path for rounded quads with box shadows.
    PIPELINE_SHADOW_QUAD = "fret.wgpu.quad.shadow_pipeline";
    /// Pipeline for inline linear fills and padding-box clips.
    PIPELINE_DECORATED_QUAD = "fret.wgpu.quad.decorated_pipeline";
    /// Shadow-free decorated quad pipeline for linear fills, padding-box clips, and inner outlines.
    PIPELINE_DECORATED_FLAT = "fret.wgpu.quad.decorated_flat_pipeline";
    /// Fast path for rounded quads.
    PIPELINE_ROUNDED_QUAD = "fret.wgpu.quad.rounded_pipeline";
    /// Solid raster glyph pipeline with simple clips.
    PIPELINE_SIMPLE_GLYPH = "fret.wgpu.glyph.simple_pipeline";
    /// Solid raster glyph pipeline with general clip chains.
    PIPELINE_SIMPLE_GLYPH_CLIPPED = "fret.wgpu.glyph.simple_clipped_pipeline";
    /// Plain quad pipeline with simple clips.
    PIPELINE_SIMPLE_QUAD = "fret.wgpu.quad.simple_pipeline";
    /// Plain quad pipeline with general clip chains.
    PIPELINE_SIMPLE_QUAD_CLIPPED = "fret.wgpu.quad.simple_clipped_pipeline";
    /// Built-in sprite pipeline.
    PIPELINE_SPRITE = "fret.wgpu.sprite.pipeline";
    /// Built-in glyph pipeline.
    PIPELINE_GLYPH = "fret.wgpu.glyph.pipeline";
    /// Simple textured quads and layer blits.
    PIPELINE_SIMPLE_EXTERNAL = "fret.wgpu.external.simple_pipeline";
    /// Built-in external texture pipeline.
    PIPELINE_EXTERNAL = "fret.wgpu.external.pipeline";
    /// Distance-field glyph pipeline.
    PIPELINE_DISTANCE_GLYPH = "fret.wgpu.glyph.distance_pipeline";
    /// Scene-backed layer composite pipeline.
    PIPELINE_LAYER_SCENE = "fret.wgpu.layer.scene_pipeline";
    /// Color-filtered layer composite pipeline.
    PIPELINE_LAYER_FILTERED = "fret.wgpu.layer.filtered_pipeline";
    /// Screen blend mask pipeline.
    PIPELINE_LAYER_SCREEN_MASK = "fret.wgpu.layer.screen_mask";
    /// Screen blend source pipeline.
    PIPELINE_LAYER_SCREEN_SOURCE = "fret.wgpu.layer.screen_source";
    /// Additive layer blend pipeline.
    PIPELINE_LAYER_ADDITIVE = "fret.wgpu.layer.additive";
    /// Multiply blend mask pipeline.
    PIPELINE_LAYER_MULTIPLY_MASK = "fret.wgpu.layer.multiply_mask";
    /// Multiply blend source pipeline.
    PIPELINE_LAYER_MULTIPLY_SOURCE = "fret.wgpu.layer.multiply_source";
    /// Fixed-function layer blend pipeline.
    PIPELINE_LAYER_BLEND = "fret.wgpu.layer.blend_pipeline";

    // Indexed paint
    /// Indexed gradient record storage.
    BUFFER_INDEXED_GRADIENT = "fret.wgpu.gradient.buffer";
    /// Indexed background image record storage.
    BUFFER_INDEXED_IMAGE = "fret.wgpu.bg_image.buffer";
    /// Indexed gradient storage binding.
    BIND_GROUP_INDEXED_GRADIENT = "fret.wgpu.gradient.binding";
    /// Indexed background image storage and sampler binding.
    BIND_GROUP_INDEXED_IMAGE = "fret.wgpu.bg_image.binding";
    /// Indexed gradient binding layout.
    BIND_GROUP_LAYOUT_INDEXED_GRADIENT = "fret.wgpu.gradient.bind_layout";
    /// Indexed background image binding layout.
    BIND_GROUP_LAYOUT_INDEXED_IMAGE = "fret.wgpu.bg_image.bind_layout";
    /// Indexed gradient pipeline layout.
    PIPELINE_LAYOUT_INDEXED_GRADIENT = "fret.wgpu.gradient.pipeline_layout";
    /// Indexed background image pipeline layout.
    PIPELINE_LAYOUT_INDEXED_IMAGE = "fret.wgpu.bg_image.pipeline_layout";
    /// Indexed gradient pipeline.
    PIPELINE_INDEXED_GRADIENT = "fret.wgpu.gradient.pipeline";
    /// Indexed background image pipeline.
    PIPELINE_INDEXED_IMAGE = "fret.wgpu.bg_image.pipeline";

    // Backdrop
    /// Root scene capture attachment.
    TEXTURE_BACKDROP_CAPTURE = "fret.wgpu.backdrop.capture_texture";
    /// Root scene capture view.
    VIEW_BACKDROP_CAPTURE = "fret.wgpu.backdrop.capture_view";
    /// Sharp backdrop snapshot texture.
    TEXTURE_BACKDROP_SNAPSHOT = "fret.wgpu.backdrop.snapshot_texture";
    /// Sharp backdrop snapshot view.
    VIEW_BACKDROP_SNAPSHOT = "fret.wgpu.backdrop.snapshot_view";
    /// Backdrop reduction or blur attachment.
    TEXTURE_BACKDROP_FILTER = "fret.wgpu.backdrop.filter_texture";
    /// Backdrop reduction or blur attachment view.
    VIEW_BACKDROP_FILTER = "fret.wgpu.backdrop.filter_view";
    /// Backdrop reduction, blur, or scene seed render pass.
    PASS_BACKDROP_FILTER = "fret.wgpu.backdrop.filter_pass";
    /// Backdrop filter parameter buffer.
    BUFFER_BACKDROP_FILTER = "fret.wgpu.backdrop.params";
    /// Custom backdrop material parameter buffer.
    BUFFER_BACKDROP_MATERIAL = "fret.wgpu.backdrop.material_params";
    /// Backdrop filter texture and parameter bindings.
    BIND_GROUP_BACKDROP_FILTER = "fret.wgpu.backdrop.binding";
    /// Custom backdrop material group 1 bindings.
    BIND_GROUP_BACKDROP_MATERIAL = "fret.wgpu.backdrop.material_binding";
    /// Scene-backed layer textures binding.
    BIND_GROUP_BACKDROP_SCENE = "fret.wgpu.backdrop.scene_binding";
    /// Scene-backed layer mask textures binding.
    BIND_GROUP_BACKDROP_MASK = "fret.wgpu.backdrop.mask_binding";
    /// Backdrop filter texture and parameter layout.
    BIND_GROUP_LAYOUT_BACKDROP_FILTER = "fret.wgpu.backdrop.bind_layout";
    /// Custom backdrop material group 1 layout.
    BIND_GROUP_LAYOUT_BACKDROP_MATERIAL = "fret.wgpu.backdrop.material_bind_layout";
    /// Scene-backed layer texture layout.
    BIND_GROUP_LAYOUT_BACKDROP_SCENE = "fret.wgpu.backdrop.scene_bind_layout";
    /// Scene-backed mask texture layout.
    BIND_GROUP_LAYOUT_BACKDROP_MASK = "fret.wgpu.backdrop.mask_bind_layout";
    /// Backdrop reduction and blur pipeline layout.
    PIPELINE_LAYOUT_BACKDROP_FILTER = "fret.wgpu.backdrop.filter_layout";
    /// Backdrop coverage pipeline layout.
    PIPELINE_LAYOUT_BACKDROP_COVERAGE = "fret.wgpu.backdrop.coverage_layout";
    /// Scene-backed layer pipeline layout.
    PIPELINE_LAYOUT_BACKDROP_SCENE = "fret.wgpu.backdrop.scene_layout";
    /// Scene-backed mask pipeline layout.
    PIPELINE_LAYOUT_BACKDROP_MASK = "fret.wgpu.backdrop.mask_layout";
    /// Backdrop composite pipeline layout.
    PIPELINE_LAYOUT_BACKDROP_COMPOSITE = "fret.wgpu.backdrop.composite_layout";
    /// Backdrop reduction pipeline.
    PIPELINE_BACKDROP_REDUCE = "fret.wgpu.backdrop.reduce_pipeline";
    /// Backdrop separable Gaussian blur pipeline.
    PIPELINE_BACKDROP_GAUSSIAN = "fret.wgpu.backdrop.blur_pipeline";
    /// Backdrop scene seed pipeline.
    PIPELINE_BACKDROP_SEED = "fret.wgpu.backdrop.seed_pipeline";
    /// Backdrop geometry coverage pipeline.
    PIPELINE_BACKDROP_COVERAGE = "fret.wgpu.backdrop.coverage_pipeline";
    /// Custom material geometry coverage pipeline for scene-backed layers.
    PIPELINE_MATERIAL_COVERAGE = "fret.wgpu.backdrop.material_coverage_pipeline";
    /// Filtered scene-backed layer coverage pipeline.
    PIPELINE_BACKDROP_SCENE_COVERAGE = "fret.wgpu.backdrop.scene_coverage_pipeline";
    /// Scene-backed destination-in mask pipeline.
    PIPELINE_LAYER_RESOLVE = "fret.wgpu.layer.resolve";
    /// Composites a contour shadow under the filtered foreground.
    PIPELINE_LAYER_SHADOW = "fret.wgpu.layer.shadow";
    /// Extracts isolated paint from a scene-backed layer before spatial filtering.
    PIPELINE_LAYER_ISOLATE = "fret.wgpu.layer.isolate";
    /// Attenuates the scene-backed destination for an alpha mask.
    PIPELINE_BACKDROP_DST_IN_MASK = "fret.wgpu.backdrop.dst_in_mask";
    /// Scene-backed destination-in underlay pipeline.
    PIPELINE_BACKDROP_DST_IN_UNDERLAY = "fret.wgpu.backdrop.dst_in_underlay";
    /// Backdrop composite pipeline.
    PIPELINE_BACKDROP_COMPOSITE = "fret.wgpu.backdrop.composite_pipeline";

    // Vello and Studio materials
    /// Resolved Vello layer texture.
    TEXTURE_VELLO_LAYER = "fret.wgpu.vello.layer_texture";
    /// Vello layer sampling view.
    VIEW_VELLO_LAYER = "fret.wgpu.vello.layer_view";
    /// Single-level Vello output view.
    VIEW_VELLO_MIP = "fret.wgpu.vello.mip_view";
    /// Vello raster scratch texture.
    TEXTURE_VELLO_RASTER = "fret.wgpu.vello.raster_texture";
    /// Vello raster scratch view.
    VIEW_VELLO_RASTER = "fret.wgpu.vello.raster_view";
    /// Vello layer depth attachment.
    TEXTURE_VELLO_DEPTH = "fret.wgpu.vello.depth_texture";
    /// Vello layer depth attachment view.
    VIEW_VELLO_DEPTH = "fret.wgpu.vello.depth_view";
    /// Vello resolve shader module.
    SHADER_VELLO_RESOLVE = "fret.wgpu.vello.shader";
    /// Vello resolve and mip generation pipeline.
    PIPELINE_VELLO_RESOLVE = "fret.wgpu.vello.pipeline";
    /// Vello resolve source extent buffer.
    BUFFER_VELLO_SCENE_EXTENT = "fret.wgpu.vello.scene_extent";
    /// Vello resolve source binding.
    BIND_GROUP_VELLO_RESOLVE = "fret.wgpu.vello.binding";
    /// Vello resolve render pass.
    PASS_VELLO_RESOLVE = "fret.wgpu.vello.pass";
    /// Studio saturation and value shader module.
    SHADER_STUDIO_SV = "fret.wgpu.studio.sv_shader";
    /// Studio saturation and value pipeline layout.
    PIPELINE_LAYOUT_STUDIO_SV = "fret.wgpu.studio.sv_layout";
    /// Studio saturation and value pipeline.
    PIPELINE_STUDIO_SV = "fret.wgpu.studio.sv_pipeline";
}

/// Checks the `fret.<subsystem>.<role>` syntax, including optional extra segments.
/// Each segment contains lowercase ASCII letters, ASCII digits, or underscores.
pub const fn is_valid_gpu_label(label: &str) -> bool {
    let [b'f', b'r', b'e', b't', b'.', rest @ ..] = label.as_bytes() else {
        return false;
    };
    let mut index = 0;
    let mut separators = 0;
    let mut has_character = false;
    while index < rest.len() {
        match rest[index] {
            b'a'..=b'z' | b'0'..=b'9' | b'_' => has_character = true,
            b'.' if has_character => {
                separators += 1;
                has_character = false;
            }
            _ => return false,
        }
        index += 1;
    }
    separators > 0 && has_character
}

/// Creates a command encoder descriptor with a static capture label.
pub fn encoder_descriptor(label: &'static str) -> wgpu::CommandEncoderDescriptor<'static> {
    wgpu::CommandEncoderDescriptor { label: Some(label) }
}

/// Creates a default texture view descriptor with a static capture label.
pub(crate) fn view_descriptor(label: &'static str) -> wgpu::TextureViewDescriptor<'static> {
    wgpu::TextureViewDescriptor {
        label: Some(label),
        ..Default::default()
    }
}

/// Pops the encoder's debug group when the recording scope exits.
#[derive(Debug)]
pub struct EncoderDebugGroup<'a>(&'a mut wgpu::CommandEncoder);

impl<'a> EncoderDebugGroup<'a> {
    /// Pushes a debug group and borrows the encoder for its duration.
    pub fn new(encoder: &'a mut wgpu::CommandEncoder, label: &str) -> Self {
        encoder.push_debug_group(label);
        Self(encoder)
    }
}

impl Deref for EncoderDebugGroup<'_> {
    type Target = wgpu::CommandEncoder;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl DerefMut for EncoderDebugGroup<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
    }
}

impl Drop for EncoderDebugGroup<'_> {
    fn drop(&mut self) {
        self.0.pop_debug_group();
    }
}

/// Pops the render pass's debug group when the recording scope exits.
#[derive(Debug)]
pub struct RenderPassDebugGroup<'a, 'b>(&'a mut wgpu::RenderPass<'b>);

impl<'a, 'b> RenderPassDebugGroup<'a, 'b> {
    /// Pushes a debug group and borrows the pass for its duration.
    pub fn new(pass: &'a mut wgpu::RenderPass<'b>, label: &str) -> Self {
        pass.push_debug_group(label);
        Self(pass)
    }
}

impl<'b> Deref for RenderPassDebugGroup<'_, 'b> {
    type Target = wgpu::RenderPass<'b>;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl DerefMut for RenderPassDebugGroup<'_, '_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
    }
}

impl Drop for RenderPassDebugGroup<'_, '_> {
    fn drop(&mut self) {
        self.0.pop_debug_group();
    }
}
