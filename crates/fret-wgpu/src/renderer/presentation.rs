//! Compositing targets for SDR surfaces backed by an 8-bit UNORM texture.

use wgpu::{TextureFormat as Format, TextureUsages as Usage};

use super::{
    PassTargetKey, RenderError, RenderSlotCall, UiPassState, UiRenderPass, WgpuUiRenderer,
    layers::{attachment_extent, attachment_texture, texture_bytes},
    pipeline::RenderPipelineSpec,
};
use crate::debug_labels;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn linear_sdr_fallback_uses_unorm_support_independently_of_isolated_layers() {
    let (adapter, device, _) = super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.capabilities.rgba16float = false;
    renderer.capabilities.isolated_layer_format = None;
    let state = renderer
        .create_sdr_surface_pass_state(Format::Bgra8Unorm, [16, 16], false)
        .unwrap();
    assert_eq!(
        state.sdr_surface.as_ref().unwrap().composition,
        Format::Rgba8Unorm
    );
}

/// Alpha convention used by the compositor for an SDR UNORM surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SdrPresentationAlpha {
    /// The compositor presents the RGB channels as opaque.
    Opaque,
    /// The compositor expects RGB premultiplied by alpha after sRGB encoding.
    Premultiplied,
}

#[derive(Debug)]
pub(super) struct SdrSurface {
    output: Format,
    composition: Format,
    alpha: SdrPresentationAlpha,
    pub(super) extent: [u32; 2],
    pub(super) linear: Option<LinearAttachment>,
}

impl SdrSurface {
    pub(super) fn needs_blit(&self) -> bool {
        !self.composition.has_srgb_suffix()
    }

    pub(super) fn blit_pass_pixels(&self, extent: [u32; 2]) -> u64 {
        if self.needs_blit() {
            super::pixel_area(extent)
        } else {
            0
        }
    }

    pub(super) fn render_target(
        &self,
        target: PassTargetKey,
    ) -> Result<PassTargetKey, RenderError> {
        if target.sample_count() != 1
            || target.depth_format().is_some()
            || ![self.output, self.composition].contains(&target.color_format())
        {
            return Err(RenderError::InvalidPresentationTarget);
        }
        Ok(target.with_color_format(self.composition))
    }

    pub(super) fn prepare(
        &mut self,
        renderer: &WgpuUiRenderer,
        size: [u32; 2],
        observer: super::Observer<'_>,
    ) {
        if !self.needs_blit()
            || self
                .linear
                .as_ref()
                .is_some_and(|target| target.size == size)
        {
            return;
        }
        self.linear = None;
        let blit = renderer.srgb_blit(self.output, self.alpha, observer);
        let view = attachment_texture(
            renderer,
            debug_labels::TEXTURE_PRESENT_LINEAR,
            self.composition,
            attachment_extent(size),
            Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING,
        )
        .create_view(&debug_labels::view_descriptor(
            debug_labels::VIEW_PRESENT_LINEAR,
        ));
        let binding = renderer
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(debug_labels::BIND_GROUP_PRESENT_SOURCE),
                layout: &blit.layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
        self.linear = Some(LinearAttachment {
            size,
            view,
            binding,
        });
    }
}

#[derive(Debug)]
pub(super) struct LinearAttachment {
    size: [u32; 2],
    view: wgpu::TextureView,
    binding: wgpu::BindGroup,
}

#[derive(Debug)]
pub(super) struct SrgbBlit {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

impl UiPassState {
    /// Uses native host capture labels for the main pass and output view of this state.
    pub fn use_host_surface_debug_labels(&mut self) {
        self.host_surface_debug_labels = true;
    }

    /// Returns the actual composition format of an SDR surface pass, for custom pipelines.
    pub fn sdr_surface_format(&self) -> Option<Format> {
        self.sdr_surface.as_ref().map(|surface| surface.composition)
    }

    /// Updates the configured physical attachment size for the next SDR surface prepare.
    pub fn set_sdr_surface_extent(&mut self, extent: [u32; 2]) {
        if let Some(surface) = &mut self.sdr_surface {
            surface.extent = extent;
        }
    }

    pub(super) fn presentation_attachment_bytes(&self) -> u64 {
        self.sdr_surface
            .as_ref()
            .and_then(|surface| surface.linear.as_ref())
            .map_or(0, |target| texture_bytes(target.view.texture()))
    }

    pub(super) fn presentation_blit_pixels(&self, extent: [u32; 2]) -> u64 {
        self.sdr_surface
            .as_ref()
            .map_or(0, |surface| surface.blit_pass_pixels(extent))
    }
}

impl WgpuUiRenderer {
    /// Creates a pass state for presenting to `Rgba8Unorm` or `Bgra8Unorm` in sRGB.
    /// Pass `srgb_view` when the surface configured the corresponding sRGB view format.
    /// Prepare with the surface format, resizing with [`UiPassState::set_sdr_surface_extent`].
    /// Record with
    /// [`Self::render_screen_to_texture_with_slots`]. Clear colors are premultiplied linear.
    pub fn create_sdr_surface_pass_state(
        &self,
        format: Format,
        extent: [u32; 2],
        srgb_view: bool,
    ) -> Option<UiPassState> {
        self.create_sdr_surface_pass_state_with_alpha(
            format,
            extent,
            srgb_view,
            SdrPresentationAlpha::Opaque,
        )
    }

    /// Creates an SDR surface pass with the compositor's alpha convention.
    /// Premultiplied presentation composites in linear light before encoding and
    /// premultiplying in sRGB. Clear colors are premultiplied linear for both modes.
    pub fn create_sdr_surface_pass_state_with_alpha(
        &self,
        format: Format,
        extent: [u32; 2],
        srgb_view: bool,
        alpha: SdrPresentationAlpha,
    ) -> Option<UiPassState> {
        if !matches!(format, Format::Rgba8Unorm | Format::Bgra8Unorm) {
            return None;
        }
        let mut state = self.create_pass_state();
        state.sdr_surface = Some(Box::new(SdrSurface {
            output: format,
            extent,
            alpha,
            composition: if srgb_view && alpha == SdrPresentationAlpha::Opaque {
                format.add_srgb_suffix()
            } else if self.capabilities.rgba16float {
                Format::Rgba16Float
            } else {
                // Preserve linear compositing and the final encoding pass at reduced precision.
                self.capabilities
                    .supports_linear_sdr()
                    .then_some(Format::Rgba8Unorm)?
            },
            linear: None,
        }));
        Some(state)
    }

    /// Clears and records the prepared screen pass into mip 0, layer 0 of a caller-owned 2D texture.
    /// For an SDR surface pass this uses the configured sRGB view or blits the completed
    /// linear composition with sRGB encoding. Record any layer prepasses first.
    pub fn render_screen_to_texture_with_slots(
        &self,
        state: &UiPassState,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        clear: wgpu::Color,
        slots: impl for<'pass> FnMut(RenderSlotCall, &mut wgpu::RenderPass<'pass>),
    ) -> Result<(), RenderError> {
        if texture.dimension() != wgpu::TextureDimension::D2 {
            return Err(RenderError::InvalidPresentationTarget);
        }
        let size = [texture.width(), texture.height()];
        let mut view_format = None;
        let mut linear = None;
        if let Some(surface) = &state.sdr_surface {
            if texture.format() != surface.output || texture.sample_count() != 1 {
                return Err(RenderError::InvalidPresentationTarget);
            }
            if surface.needs_blit() {
                let target = surface
                    .linear
                    .as_ref()
                    .filter(|target| target.size == size)
                    .ok_or(RenderError::InvalidAttachmentExtent)?;
                linear = Some((target, surface.alpha));
            } else {
                view_format = Some(surface.composition);
            }
        }
        let (view_label, pass_label, present_label) = if state.host_surface_debug_labels {
            (
                debug_labels::VIEW_HOST_SURFACE,
                debug_labels::PASS_HOST_MAIN,
                debug_labels::PASS_HOST_PRESENT,
            )
        } else {
            (
                debug_labels::VIEW_WGPU_OUTPUT,
                debug_labels::PASS_WGPU_MAIN,
                debug_labels::PASS_WGPU_PRESENT,
            )
        };
        let output = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some(view_label),
            format: view_format,
            dimension: Some(wgpu::TextureViewDimension::D2),
            base_mip_level: 0,
            mip_level_count: Some(1),
            base_array_layer: 0,
            array_layer_count: Some(1),
            ..Default::default()
        });
        {
            let view = linear.map_or(&output, |(target, _)| &target.view);
            let mut pass = color_pass(encoder, view, clear, pass_label);
            self.render_screen_with_slots(state, &mut UiRenderPass::new(&mut pass, size), slots)?;
        }
        if let Some((target, alpha)) = linear {
            let blit = self.shaders.srgb_blits[blit_index(texture.format(), alpha)]
                .get()
                .expect("presentation pipeline prepared");
            let mut pass = color_pass(encoder, &output, wgpu::Color::TRANSPARENT, present_label);
            pass.set_pipeline(&blit.pipeline);
            pass.set_bind_group(1, &target.binding, &[]);
            pass.draw(0..4, 0..1);
        }
        Ok(())
    }

    fn srgb_blit(
        &self,
        output: Format,
        alpha: SdrPresentationAlpha,
        observer: super::Observer<'_>,
    ) -> &SrgbBlit {
        let premultiplied = alpha == SdrPresentationAlpha::Premultiplied;
        let index = blit_index(output, alpha);
        self.shaders.srgb_blits[index].get_or_init(|| {
            let device = &self.device;
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(debug_labels::BIND_GROUP_LAYOUT_PRESENT_SOURCE),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                }],
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(debug_labels::PIPELINE_LAYOUT_PRESENT),
                bind_group_layouts: &[None, Some(&layout)],
                immediate_size: 0,
            });
            let pipeline = RenderPipelineSpec {
                label: debug_labels::PIPELINE_PRESENT,
                layout: &pipeline_layout,
                module: self.shaders.external_shader(self, observer),
                target: PassTargetKey::new(output),
                vertex_entry: "vs_filter",
                fragment_entry: "fs_present_srgb",
                blend: None,
                constants: &[("FRET_PRESENT_PREMULTIPLIED", f64::from(premultiplied))],
            }
            .build(device, self.raw_pipeline_cache(), observer);
            SrgbBlit { layout, pipeline }
        })
    }
}

fn blit_index(output: Format, alpha: SdrPresentationAlpha) -> usize {
    2 * usize::from(output == Format::Bgra8Unorm)
        + usize::from(alpha == SdrPresentationAlpha::Premultiplied)
}

fn color_pass<'encoder>(
    encoder: &'encoder mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    clear: wgpu::Color,
    label: &'static str,
) -> wgpu::RenderPass<'encoder> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(clear),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}
