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
        let texture = color_texture(device, "Fret Vello layer", size, format, levels);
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
        let view = texture.create_view(&Default::default());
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
                    label: Some("Fret Vello depth"),
                    size: depth_size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: DEPTH_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&Default::default())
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
        encode_pass(encoder, &pipeline, &resolve.attachment, &group);
        if !resolve.mips.is_empty() {
            let pipeline = self.pipeline(device, format, OutputPass::Mip);
            for (target, group) in &resolve.mips {
                encode_pass(encoder, pipeline, target, group);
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
                label: Some("Fret Vello output"),
                source: wgpu::ShaderSource::Wgsl(
                    include_str!("../shaders/vello_resolve.wgsl").into(),
                ),
            })
        });
        self.pipelines.entry((format, pass)).or_insert_with(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Fret Vello output"),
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
            "Fret Vello conversion source",
            size,
            RASTER_FORMAT,
            1,
        );
        Self {
            view: texture.create_view(&Default::default()),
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
    label: &str,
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
    })
}

fn mip_view(texture: &wgpu::Texture, base_mip_level: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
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
        label: Some("Fret Vello scene extent"),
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
        label: Some("Fret Vello output"),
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
        label: Some("Fret Vello output"),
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
mod tests {
    use super::*;
    use crate::vello_layer::{VelloLayerId, VelloLayerRenderer, vello_gpu};

    #[test]
    fn oversized_conversion_source_is_not_retained() {
        let (device, _) = wgpu::Device::noop(&Default::default());
        let mut conversion = TargetConversion::default();
        let limit = device.limits().max_texture_dimension_2d;
        let small = backing_size([16, 16], None, limit);
        let warm = conversion.raster_view(&device, small);
        let size = backing_size([4097, 4097], None, limit);
        assert_eq!(texture_bytes(size, RASTER_FORMAT, 1), 512 * 1024 * 1024);
        let first = conversion.raster_view(&device, size);
        let second = conversion.raster_view(&device, size);
        assert_eq!(first.texture(), second.texture());
        assert_eq!(conversion.raster_allocations, 2);
        assert_eq!(
            conversion.raster_view(&device, small).texture(),
            warm.texture()
        );
        conversion.finish_batch();
        assert_eq!(conversion.raster_bytes, 16 * 16 * 8);
    }

    #[test]
    fn conversion_evicts_the_least_recently_used_bucket() {
        let (device, _) = wgpu::Device::noop(&Default::default());
        let limit = device.limits().max_texture_dimension_2d;
        let [a, b, c] = [[16, 8], [8, 16], [32, 4]].map(|size| backing_size(size, None, limit));
        let mut conversion = TargetConversion {
            budget: 2 * 1024,
            ..TargetConversion::default()
        };
        let first = conversion.raster_view(&device, a);
        let older = conversion.raster_view(&device, b);
        assert_eq!(
            conversion.raster_view(&device, a).texture(),
            first.texture()
        );
        conversion.raster_view(&device, c);
        conversion.finish_batch();
        assert_eq!(conversion.raster.len(), 2);
        assert_eq!(conversion.raster_bytes, 2 * 1024);
        assert_eq!(
            conversion.raster_view(&device, a).texture(),
            first.texture()
        );
        assert_ne!(
            conversion.raster_view(&device, b).texture(),
            older.texture()
        );
    }

    #[test]
    fn conversion_budgets_the_output_mips_and_depth_with_the_raster() {
        let (device, _) = wgpu::Device::noop(&Default::default());
        let limit = device.limits().max_texture_dimension_2d;
        let wide = backing_size([5, 3], None, limit);
        let tall = backing_size([3, 5], None, limit);
        let raster_bytes = 32 * 8;
        let output_bytes = (32 + 8 + 2 + 1) * 8 + 32 * 4;
        let mut conversion = TargetConversion {
            budget: raster_bytes + output_bytes,
            ..TargetConversion::default()
        };
        let older = conversion.raster_view(&device, tall);
        let raster = conversion.raster_view(&device, wide);
        assert_eq!(conversion.raster_bytes, 2 * raster_bytes);
        let target = conversion.layer_target(
            &device,
            wide,
            VelloLayerOptions {
                format: crate::vello_layer::VelloLayerFormat::Rgba16Float,
                depth: true,
                mipmaps: true,
            },
            &raster,
        );
        assert_eq!(
            conversion.live_output_bytes.load(Ordering::Relaxed),
            output_bytes
        );
        conversion.finish_batch();
        assert_eq!(conversion.raster_bytes, raster_bytes);
        assert_eq!(
            conversion.raster_view(&device, wide).texture(),
            raster.texture()
        );
        assert_ne!(
            conversion.raster_view(&device, tall).texture(),
            older.texture()
        );

        let alias = target.clone();
        drop(target);
        assert_eq!(
            conversion.live_output_bytes.load(Ordering::Relaxed),
            output_bytes
        );
        drop(alias);
        assert_eq!(conversion.live_output_bytes.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn repeated_over_budget_resolves_share_one_texture_and_binding_in_an_encoder() {
        let (device, queue) = wgpu::Device::noop(&Default::default());
        let mut conversion = TargetConversion {
            budget: 1,
            ..TargetConversion::default()
        };
        let size = backing_size([16, 16], None, device.limits().max_texture_dimension_2d);
        let source = conversion.raster_view(&device, size);
        let target = conversion.layer_target(&device, size, VelloLayerOptions::default(), &source);
        let mut encoder = device.create_command_encoder(&Default::default());
        for _ in 0..16 {
            assert_eq!(conversion.raster_view(&device, size), source);
            conversion.write(&device, &queue, &mut encoder, &target, [16; 2]);
        }
        assert_eq!(conversion.raster_allocations, 1);
        assert_eq!(conversion.raster[0].bindings.len(), 1);
        conversion.finish_batch();
        assert_eq!(conversion.raster_bytes, 0);
        queue.submit([encoder.finish()]);
    }

    #[test]
    fn conversion_reuses_dirty_layer_buckets_until_reset() {
        let instance = wgpu::Instance::default();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            eprintln!("Skipping fret-wgpu vello layer test: no GPU adapter");
            return;
        };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let mut layers = VelloLayerRenderer::new(&device, &queue);
        let bindings = vello_gpu::TextureBindings::new();
        let scenes = [
            vello_gpu::Scene::new(48, 26),
            vello_gpu::Scene::new(26, 48),
            vello_gpu::Scene::new(60, 29),
        ];
        let render = |layers: &mut VelloLayerRenderer, revision, order: [usize; 3]| {
            let mut encoder = device.create_command_encoder(&Default::default());
            let mut prepass = layers.begin_prepass();
            for index in order {
                prepass
                    .render(
                        &mut encoder,
                        VelloLayerId(index as u32),
                        revision,
                        &scenes[index],
                        &bindings,
                        VelloLayerOptions {
                            mipmaps: true,
                            ..VelloLayerOptions::default()
                        },
                    )
                    .unwrap();
            }
            prepass.submitted(&queue.submit([encoder.finish()]));
        };
        render(&mut layers, 1, [0, 1, 2]);
        let raster_views = |conversion: &TargetConversion| {
            conversion
                .raster
                .iter()
                .map(|bucket| (bucket.view.texture().size(), bucket.view.clone()))
                .collect::<FxHashMap<_, _>>()
        };
        let original = raster_views(&layers.conversion);
        let resolve = layers.layers[&VelloLayerId(0)].target.resolve.clone();
        assert!(!resolve.mips.is_empty());
        assert_eq!(original.len(), 2, "wide and tall backing buckets");
        render(&mut layers, 2, [2, 1, 0]);
        assert_eq!(raster_views(&layers.conversion), original);
        assert!(Arc::ptr_eq(
            &layers.layers[&VelloLayerId(0)].target.resolve,
            &resolve
        ));
        drop(resolve);
        assert_eq!(layers.clear().len(), 3);
        assert_eq!(
            layers.conversion.live_output_bytes.load(Ordering::Relaxed),
            0
        );
        assert_eq!(raster_views(&layers.conversion), original);
        assert!(layers.reset_and_shrink().is_empty());
        assert!(layers.conversion.raster.is_empty());
        render(&mut layers, 3, [0, 1, 2]);
        let rebuilt = raster_views(&layers.conversion);
        assert_eq!(rebuilt.len(), original.len());
        assert!(original.iter().all(|(size, view)| rebuilt[size] != *view));
    }
}
