use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use fret_render::{AlphaMode, ColorTransfer};
use rustc_hash::FxHashMap;

use super::VelloLayerOptions;
use crate::debug_labels::{self, EncoderDebugGroup};
use crate::renderer::bucket_extent;
use crate::{ExternalTextureDesc, TextureSamplerDesc};

// Live outputs consume the budget first. Scratch is retained only in the remaining space.
const TARGET_BUDGET_BYTES: u64 = 64 * 1024 * 1024;
const RASTER_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth24Plus;
const RESOLVE_BINDINGS_PER_BUCKET: usize = 8;

pub(super) fn backing_size(
    [width, height]: [u16; 2],
    previous: Option<wgpu::Extent3d>,
    limit: u32,
) -> wgpu::Extent3d {
    bucket_extent(
        [u32::from(width), u32::from(height)],
        previous,
        limit.min(u32::from(u16::MAX)),
    )
}

#[derive(Debug, Clone)]
pub(super) struct LayerTarget {
    pub(super) texture: ExternalTextureDesc,
    resolve: Arc<ResolveTarget>,
    pub(super) depth: Option<wgpu::TextureView>,
}

#[derive(Debug)]
struct ResolveTarget {
    attachment: wgpu::TextureView,
    mips: Vec<(wgpu::TextureView, wgpu::BindGroup)>,
    live_output_bytes: Arc<AtomicU64>,
    bytes: u64,
}

impl Drop for ResolveTarget {
    fn drop(&mut self) {
        self.live_output_bytes
            .fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

fn depth_usage(transient: Option<bool>, store: wgpu::StoreOp, reload: bool) -> wgpu::TextureUsages {
    use wgpu::TextureUsages as Usage;
    let mut usage = Usage::RENDER_ATTACHMENT;
    if transient == Some(true) && store == wgpu::StoreOp::Discard && !reload {
        usage |= Usage::TRANSIENT_ATTACHMENT;
    }
    usage
}

impl TargetConversion {
    pub(super) fn layer_target(
        &mut self,
        device: &wgpu::Device,
        size: wgpu::Extent3d,
        options: VelloLayerOptions,
        source: &wgpu::TextureView,
    ) -> LayerTarget {
        let format = options.format.texture_format();
        let levels = if options.mipmaps {
            size.max_mips(wgpu::TextureDimension::D2)
        } else {
            1
        };
        let depth_size = source.texture().size();
        let bytes = texture_bytes(size, format, levels)
            + if options.depth {
                texture_bytes(depth_size, DEPTH_FORMAT, 1)
            } else {
                0
            };
        let texture = color_texture(
            device,
            debug_labels::TEXTURE_VELLO_LAYER,
            size,
            format,
            levels,
        );
        let transfer = if options.linear_output() {
            ColorTransfer::Linear
        } else {
            ColorTransfer::Srgb
        };
        let sampler = TextureSamplerDesc {
            mipmap_filter: if options.mipmaps {
                wgpu::MipmapFilterMode::Linear
            } else {
                wgpu::MipmapFilterMode::Nearest
            },
            ..TextureSamplerDesc::LINEAR
        };
        let view = texture.create_view(&debug_labels::view_descriptor(
            debug_labels::VIEW_VELLO_LAYER,
        ));
        let attachment = if levels == 1 {
            view.clone()
        } else {
            mip_view(&texture, 0)
        };
        let sampled = ExternalTextureDesc::from_default_view(
            view,
            transfer,
            AlphaMode::Premultiplied,
            sampler,
        );
        let depth = options.depth.then(|| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(debug_labels::TEXTURE_VELLO_DEPTH),
                    size: depth_size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: DEPTH_FORMAT,
                    // vello_gpu 0.5 strip passes store depth and may load it again.
                    // Transient depth is legal only for clear/discard consumers.
                    usage: depth_usage(
                        device.adapter_info().transient_saves_memory,
                        wgpu::StoreOp::Store,
                        true,
                    ),
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&debug_labels::view_descriptor(
                    debug_labels::VIEW_VELLO_DEPTH,
                ))
        });
        let mut mips = Vec::with_capacity(levels.saturating_sub(1) as usize);
        if levels > 1 {
            let pipeline = self.pipeline(device, format, OutputPass::Mip);
            for level in 1..levels {
                let view = mip_view(&texture, level);
                let source = mips.last().map_or(&attachment, |(view, _)| view);
                let binding = output_binding(device, pipeline, source, None);
                mips.push((view, binding));
            }
        }
        self.live_output_bytes.fetch_add(bytes, Ordering::Relaxed);
        LayerTarget {
            texture: sampled,
            resolve: Arc::new(ResolveTarget {
                attachment,
                mips,
                live_output_bytes: self.live_output_bytes.clone(),
                bytes,
            }),
            depth,
        }
    }
}

#[derive(Debug)]
pub(super) struct TargetConversion {
    raster: VecDeque<RasterBucket>,
    raster_bytes: u64,
    live_output_bytes: Arc<AtomicU64>,
    budget: u64,
    #[cfg(test)]
    raster_allocations: usize,
    shader: Option<wgpu::ShaderModule>,
    pipelines: FxHashMap<(wgpu::TextureFormat, OutputPass), wgpu::RenderPipeline>,
}

impl Default for TargetConversion {
    fn default() -> Self {
        Self {
            raster: VecDeque::new(),
            raster_bytes: 0,
            live_output_bytes: Arc::default(),
            budget: TARGET_BUDGET_BYTES,
            #[cfg(test)]
            raster_allocations: 0,
            shader: None,
            pipelines: FxHashMap::default(),
        }
    }
}

impl TargetConversion {
    pub(super) fn raster_view(
        &mut self,
        device: &wgpu::Device,
        size: wgpu::Extent3d,
    ) -> wgpu::TextureView {
        let cached = self
            .raster
            .iter()
            .position(|bucket| bucket.view.texture().size() == size)
            .and_then(|index| self.raster.remove(index));
        let bucket = cached.unwrap_or_else(|| {
            let bytes = texture_bytes(size, RASTER_FORMAT, 1);
            self.raster_bytes += bytes;
            #[cfg(test)]
            {
                self.raster_allocations += 1;
            }
            RasterBucket::new(device, size, bytes)
        });
        let view = bucket.view.clone();
        // Raster and resolve commands are ordered in the encoder. Keep one source per size
        // through the batch, including sources too large to keep between batches.
        self.raster.push_back(bucket);
        view
    }

    pub(super) fn finish_batch(&mut self) {
        self.trim_raster(self.raster_budget());
    }

    fn raster_budget(&self) -> u64 {
        self.budget
            .saturating_sub(self.live_output_bytes.load(Ordering::Relaxed))
    }

    fn trim_raster(&mut self, budget: u64) {
        while self.raster_bytes > budget {
            let Some(bucket) = self.raster.pop_front() else {
                break;
            };
            // Recorded commands retain their views and bindings through GPU completion.
            self.raster_bytes -= bucket.bytes;
        }
    }

    pub(super) fn write(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &LayerTarget,
        extent: [u32; 2],
    ) {
        let format = target.texture.texture().format();
        let pass = match target.texture.transfer {
            ColorTransfer::Linear => OutputPass::Linear,
            ColorTransfer::Srgb => OutputPass::Pad,
        };
        let pipeline = self.pipeline(device, format, pass).clone();
        let Some(bucket) = self.raster.back_mut() else {
            return;
        };
        let group = bucket.resolve_binding(
            device,
            queue,
            &pipeline,
            ResolveKey {
                format,
                pass,
                extent,
            },
        );
        let resolve = &target.resolve;
        let mut encoder = EncoderDebugGroup::new(encoder, debug_labels::GROUP_WGPU_VELLO);
        encoder.insert_debug_marker(debug_labels::MARKER_VELLO_COMPOSITE);
        encode_pass(&mut encoder, &pipeline, &resolve.attachment, &group);
        if !resolve.mips.is_empty() {
            let pipeline = self.pipeline(device, format, OutputPass::Mip);
            for (target, group) in &resolve.mips {
                encode_pass(&mut encoder, pipeline, target, group);
            }
        }
    }

    fn pipeline(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        pass: OutputPass,
    ) -> &wgpu::RenderPipeline {
        let shader = self.shader.get_or_insert_with(|| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(debug_labels::SHADER_VELLO_RESOLVE),
                source: wgpu::ShaderSource::Wgsl(
                    include_str!("../shaders/vello_resolve.wgsl").into(),
                ),
            })
        });
        self.pipelines.entry((format, pass)).or_insert_with(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(debug_labels::PIPELINE_VELLO_RESOLVE),
                layout: None,
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some(match pass {
                        OutputPass::Linear => "fs_color",
                        OutputPass::Pad => "fs_pad",
                        OutputPass::Mip => "fs_mip",
                    }),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        })
    }
}

#[derive(Debug)]
struct RasterBucket {
    view: wgpu::TextureView,
    bytes: u64,
    bindings: VecDeque<(ResolveKey, wgpu::BindGroup)>,
}

impl RasterBucket {
    fn new(device: &wgpu::Device, size: wgpu::Extent3d, bytes: u64) -> Self {
        let texture = color_texture(
            device,
            debug_labels::TEXTURE_VELLO_RASTER,
            size,
            RASTER_FORMAT,
            1,
        );
        Self {
            view: texture.create_view(&debug_labels::view_descriptor(
                debug_labels::VIEW_VELLO_RASTER,
            )),
            bytes,
            bindings: VecDeque::new(),
        }
    }

    fn resolve_binding(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipeline: &wgpu::RenderPipeline,
        key: ResolveKey,
    ) -> wgpu::BindGroup {
        let cached = self
            .bindings
            .iter()
            .position(|(candidate, _)| *candidate == key)
            .and_then(|index| self.bindings.remove(index));
        let group = cached.map_or_else(
            || resolve_binding(device, queue, pipeline, &self.view, key.extent),
            |(_, group)| group,
        );
        if self.bindings.len() == RESOLVE_BINDINGS_PER_BUCKET {
            self.bindings.pop_front();
        }
        self.bindings.push_back((key, group.clone()));
        group
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResolveKey {
    format: wgpu::TextureFormat,
    pass: OutputPass,
    extent: [u32; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum OutputPass {
    Linear,
    Pad,
    Mip,
}

fn texture_bytes(size: wgpu::Extent3d, format: wgpu::TextureFormat, levels: u32) -> u64 {
    // Depth24Plus has no defined copy size. Budget it as a four-byte depth texel.
    let bytes_per_texel = u64::from(format.block_copy_size(None).unwrap_or(4));
    (0..levels)
        .map(|level| {
            let mip = size.mip_level_size(level, wgpu::TextureDimension::D2);
            u64::from(mip.width) * u64::from(mip.height) * bytes_per_texel
        })
        .sum()
}

fn color_texture(
    device: &wgpu::Device,
    label: &'static str,
    size: wgpu::Extent3d,
    format: wgpu::TextureFormat,
    mip_level_count: u32,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn mip_view(texture: &wgpu::Texture, base_mip_level: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some(debug_labels::VIEW_VELLO_MIP),
        base_mip_level,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

fn resolve_binding(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipeline: &wgpu::RenderPipeline,
    source: &wgpu::TextureView,
    extent: [u32; 2],
) -> wgpu::BindGroup {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(debug_labels::BUFFER_VELLO_SCENE_EXTENT),
        size: size_of::<[u32; 2]>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    // Each binding uses one immutable extent so later queue uploads cannot affect earlier passes.
    queue.write_buffer(&buffer, 0, bytemuck::bytes_of(&extent));
    output_binding(device, pipeline, source, Some(&buffer))
}

fn output_binding(
    device: &wgpu::Device,
    pipeline: &wgpu::RenderPipeline,
    source: &wgpu::TextureView,
    extent: Option<&wgpu::Buffer>,
) -> wgpu::BindGroup {
    let texture_entry = wgpu::BindGroupEntry {
        binding: 0,
        resource: wgpu::BindingResource::TextureView(source),
    };
    let extent_entry = extent.map(|buffer| wgpu::BindGroupEntry {
        binding: 1,
        resource: buffer.as_entire_binding(),
    });
    let entries = match extent_entry {
        Some(extent) => &[texture_entry, extent][..],
        None => &[texture_entry],
    };
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(debug_labels::BIND_GROUP_VELLO_RESOLVE),
        layout: &pipeline.get_bind_group_layout(0),
        entries,
    })
}

fn encode_pass(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    target: &wgpu::TextureView,
    group: &wgpu::BindGroup,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(debug_labels::PASS_VELLO_RESOLVE),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
