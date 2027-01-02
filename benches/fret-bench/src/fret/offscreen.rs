use std::{
    fs::File,
    io::BufWriter,
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

use fret_render::{DrawList, UiSurface};
use fret_wgpu::{
    FrameRingUpload, FrameStats, PassTargetKey, RenderError, StagingError, StagingRing,
    UiPassState, UiRenderPass, WgpuUiRenderer,
};

use super::FrameOutput;
use crate::Gpu;
use crate::profile::{FrameAllocations, GpuMetrics, StageAllocations};

#[derive(Debug)]
enum OffscreenError {
    Render(RenderError),
    Staging(StagingError),
    Poll(wgpu::PollError),
    MissingSubmission,
}

impl std::fmt::Display for OffscreenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Render(error) => write!(f, "render error: {error}"),
            Self::Staging(error) => write!(f, "staging error: {error}"),
            Self::Poll(error) => write!(f, "device poll error: {error}"),
            Self::MissingSubmission => write!(f, "offscreen UI submission missing"),
        }
    }
}

impl From<RenderError> for OffscreenError {
    fn from(error: RenderError) -> Self {
        Self::Render(error)
    }
}

impl From<StagingError> for OffscreenError {
    fn from(error: StagingError) -> Self {
        Self::Staging(error)
    }
}

impl From<wgpu::PollError> for OffscreenError {
    fn from(error: wgpu::PollError) -> Self {
        Self::Poll(error)
    }
}

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

fn request_device() -> Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue), String> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))
        .map_err(|error| format!("wgpu adapter unavailable ({error})"))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))
        .map_err(|error| format!("wgpu device unavailable ({error})"))?;
    Ok((adapter, device, queue))
}

fn target(device: &wgpu::Device, size: [u32; 2], format: wgpu::TextureFormat) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("Fret benchmark attachment"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | if format == FORMAT {
                    wgpu::TextureUsages::COPY_SRC
                } else {
                    wgpu::TextureUsages::empty()
                },
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default())
}

pub fn totals(stats: FrameStats) -> Gpu {
    Gpu {
        draw_calls: stats.draw_calls,
        instance_upload_bytes: stats.instance_upload_bytes,
        uploaded_bytes: stats.instance_upload_bytes + stats.atlas_upload_bytes,
    }
}

#[derive(Debug)]
pub struct Offscreen {
    adapter: wgpu::AdapterInfo,
    device: wgpu::Device,
    queue: wgpu::Queue,
    view: wgpu::TextureView,
    depth: Option<(wgpu::TextureView, wgpu::RenderPipeline)>,
    renderer: WgpuUiRenderer,
    state: UiPassState,
    ring: StagingRing,
    scale_factor: f32,
    size: [u32; 2],
}

fn measure_stage<T>(stage: Option<&mut StageAllocations>, work: impl FnOnce() -> T) -> T {
    match stage {
        Some(stage) => stage.measure(work),
        None => work(),
    }
}

impl Offscreen {
    pub fn new(size: [u32; 2], caller_scene: bool) -> Result<Self, String> {
        let (adapter, device, queue) = request_device()?;
        let renderer = WgpuUiRenderer::new(&device, &adapter)
            .map_err(|error| format!("unsupported Fret renderer device ({error:?})"))?;
        let state = renderer.create_pass_state();
        let ring = StagingRing::with_chunk_size(&device, 2 * 1024 * 1024);
        let view = target(&device, size, FORMAT);
        let depth = caller_scene.then(|| (target(&device, size, DEPTH), scene_pipeline(&device)));
        Ok(Self {
            adapter: adapter.get_info(),
            device,
            queue,
            view,
            depth,
            renderer,
            state,
            ring,
            scale_factor: 1.0,
            size,
        })
    }

    /// Keep the physical attachment size and scale the logical viewport.
    pub fn with_scale_factor(mut self, scale: f32) -> Self {
        assert!(scale.is_finite() && scale > 0.0);
        self.scale_factor = scale;
        self
    }

    pub fn resize(&mut self, size: [u32; 2]) {
        if self.size == size {
            return;
        }
        self.view = target(&self.device, size, FORMAT);
        if let Some((depth, _)) = &mut self.depth {
            *depth = target(&self.device, size, DEPTH);
        }
        self.size = size;
    }

    pub fn register_quad_material(
        &mut self,
        name: &str,
        wgsl: &str,
    ) -> Option<fret_render::MaterialId> {
        fret_wgpu::register_quad_material(&self.device, &mut self.renderer, name, wgsl)
    }

    pub fn render(&mut self, frame: &FrameOutput) -> Gpu {
        let (stats, _, _) = self.render_frame(frame);
        totals(stats)
    }

    pub fn render_timed(&mut self, frame: &FrameOutput) -> (GpuMetrics, f64, f64) {
        let start = Instant::now();
        let (metrics, prepared, completed) = self.render_stamped(frame);
        (
            metrics,
            (prepared - start).as_secs_f64() * 1000.0,
            (completed - prepared).as_secs_f64() * 1000.0,
        )
    }

    /// Return the prepare and render completion boundaries on the host clock.
    pub fn render_stamped(&mut self, frame: &FrameOutput) -> (GpuMetrics, Instant, Instant) {
        let (stats, prepared, completed) = self.render_frame(frame);
        (stats.into(), prepared, completed)
    }

    pub fn render_scene(&mut self) {
        assert!(self.depth.is_some());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: self.depth.as_ref().map(|(view, _)| {
                    wgpu::RenderPassDepthStencilAttachment {
                        view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }
                }),
                ..Default::default()
            });
            if let Some((_, pipeline)) = &self.depth {
                pass.set_pipeline(pipeline);
                pass.draw(0..3, 0..1);
            }
        }
        let submission = self
            .queue
            .submit([encoder.finish()])
            .expect("offscreen submission was rejected");
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: None,
            })
            .expect("complete offscreen submission");
    }

    /// Include resize and ring finalization in prepare, and GPU completion in render.
    pub fn profile_frame(
        &mut self,
        frame: &FrameOutput,
        size: [u32; 2],
        allocations: &mut FrameAllocations,
    ) -> (GpuMetrics, Instant, Instant) {
        let (stats, prepared, _, completed) = self
            .try_render_frame(frame, size, Some(allocations))
            .unwrap_or_else(|error| panic!("render offscreen UI: {error}"));
        (stats.into(), prepared, completed)
    }

    /// Host timestamps after preparation, queue submission and device completion.
    pub fn render_with_submission(
        &mut self,
        frame: &FrameOutput,
    ) -> (GpuMetrics, Instant, Instant, Instant) {
        let (stats, prepared, submitted, completed) = self
            .try_render_frame(frame, self.size, None)
            .unwrap_or_else(|error| panic!("render offscreen UI: {error}"));
        (stats.into(), prepared, submitted, completed)
    }

    fn try_render_frame(
        &mut self,
        frame: &FrameOutput,
        size: [u32; 2],
        mut allocations: Option<&mut FrameAllocations>,
    ) -> Result<(FrameStats, Instant, Instant, Instant), OffscreenError> {
        let (stats, prepared, submission) =
            match self.submit_frame(frame, size, allocations.as_deref_mut()) {
                Ok(done) => done,
                Err(error) => {
                    // The unsubmitted encoder has dropped, cancelling any deferred remaps.
                    self.ring.abort_unsubmitted();
                    return Err(error);
                }
            };
        let submitted = Instant::now();
        let submission = submission
            .into_index()
            .ok_or(OffscreenError::MissingSubmission)?;
        measure_stage(allocations.map(|a| &mut a.wgpu_render), || {
            self.device.poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: None,
            })?;
            self.ring.recall()?;
            Ok::<_, OffscreenError>(())
        })?;
        Ok((stats, prepared, submitted, Instant::now()))
    }

    fn submit_frame(
        &mut self,
        frame: &FrameOutput,
        size: [u32; 2],
        mut allocations: Option<&mut FrameAllocations>,
    ) -> Result<(FrameStats, Instant, fret_wgpu::SubmissionReceipt), OffscreenError> {
        let (staged, mut encoder, view, depth, queue) = measure_stage(
            allocations.as_deref_mut().map(|a| &mut a.wgpu_prepare),
            move || {
                self.resize(size);
                let surface = UiSurface::Offscreen {
                    width: self.size[0] as f32 / self.scale_factor,
                    height: self.size[1] as f32 / self.scale_factor,
                    scale_factor: self.scale_factor,
                };
                let mut pass_target = PassTargetKey::new(FORMAT);
                if self.depth.is_some() {
                    pass_target = pass_target.with_depth_format(DEPTH);
                }
                self.ring.begin_frame()?;
                let mut encoder = self.device.create_command_encoder(&Default::default());
                let staged = self.renderer.prepare_with_ring(
                    &mut self.state,
                    &frame.list,
                    pass_target,
                    surface,
                    &frame.text,
                    FrameRingUpload::new(&mut encoder, &mut self.ring),
                )?;
                self.ring.finish(&mut encoder)?;
                Ok::<_, OffscreenError>((staged, encoder, &self.view, &self.depth, &self.queue))
            },
        )?;
        let prepared = Instant::now();
        let stats = staged.stats();
        measure_stage(allocations.map(|a| &mut a.wgpu_render), || {
            let submission = staged
                .submit_with_recording::<OffscreenError>(|renderer, recording| {
                    {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: depth.as_ref().map(|(view, _)| {
                                wgpu::RenderPassDepthStencilAttachment {
                                    view,
                                    depth_ops: Some(wgpu::Operations {
                                        load: wgpu::LoadOp::Clear(1.0),
                                        store: wgpu::StoreOp::Discard,
                                    }),
                                    stencil_ops: None,
                                }
                            }),
                            ..Default::default()
                        });
                        if let Some((_, pipeline)) = depth {
                            pass.set_pipeline(pipeline);
                            pass.draw(0..3, 0..1);
                        }
                        renderer.render_screen(
                            recording.state(),
                            &mut UiRenderPass::new(&mut pass, size),
                        )?;
                    }
                    let submission = queue
                        .submit([encoder.finish()])
                        .ok_or(OffscreenError::MissingSubmission)?;
                    Ok(Some(fret_wgpu::SubmissionReceipt::from_index(submission)))
                })?
                .ok_or(OffscreenError::MissingSubmission)?;
            Ok((stats, prepared, submission))
        })
    }

    fn render_frame(&mut self, frame: &FrameOutput) -> (FrameStats, Instant, Instant) {
        self.try_render_frame(frame, self.size, None)
            .map(|(stats, prepared, _, completed)| (stats, prepared, completed))
            .unwrap_or_else(|error| panic!("render offscreen UI: {error}"))
    }

    pub fn receipt(&self) -> serde_json::Value {
        serde_json::json!({
            "adapter": self.adapter.name,
            "backend": format!("{:?}", self.adapter.backend),
            "device_type": format!("{:?}", self.adapter.device_type),
            "adapter_driver": self.adapter.driver,
            "adapter_driver_info": self.adapter.driver_info,
            "attachment": format!("Rgba8Unorm, 1x, scale {:?}", self.scale_factor),
            "depth_attachment": self.depth.is_some().then_some("Depth32Float"),
        })
    }

    pub fn capture(&self, directory: &Path, case: &str) {
        let [width, height] = self.size;
        let row_bytes = width * 4;
        let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let stride = row_bytes.div_ceil(alignment) * alignment;
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Offscreen benchmark readback"),
            size: u64::from(stride) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.view.texture().as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let submission = self
            .queue
            .submit([encoder.finish()])
            .expect("offscreen readback submission was rejected");
        let (send, receive) = mpsc::sync_channel(1);
        readback.map_async(wgpu::MapMode::Read, .., move |result| {
            send.send(result).unwrap()
        });
        let timeout = Duration::from_secs(10);
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(timeout),
            })
            .unwrap();
        receive
            .recv_timeout(timeout)
            .unwrap()
            .expect("map offscreen pixels");
        let bytes = readback.get_mapped_range(..).unwrap();
        let mut pixels = Vec::with_capacity(row_bytes as usize * height as usize);
        for row in bytes.chunks_exact(stride as usize) {
            pixels.extend_from_slice(&row[..row_bytes as usize]);
        }
        write_capture(directory, case, self.size, &pixels, true);
    }
}

pub fn write_capture(
    directory: &Path,
    case: &str,
    [width, height]: [u32; 2],
    pixels: &[u8],
    linear: bool,
) {
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[..3] != [0, 0, 0]),
        "rendered offscreen frame has no content"
    );
    let output = BufWriter::new(File::create(directory.join(format!("{case}.png"))).unwrap());
    let mut encoder = png::Encoder::new(output, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    if linear {
        encoder.set_source_gamma(png::ScaledFloat::new(1.0));
    } else {
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    }
    encoder
        .write_header()
        .unwrap()
        .write_image_data(pixels)
        .unwrap();
}

pub fn capture_if_requested(gpu: &Offscreen, case: &str) {
    if let Some(directory) = std::env::var_os("FRET_BENCH_CAPTURE_DIR") {
        gpu.capture(Path::new(&directory), case);
    }
}

fn scene_pipeline(device: &wgpu::Device) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Benchmark caller scene"),
        source: wgpu::ShaderSource::Wgsl(r#"
@vertex fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let points = array(vec4(-0.85, -0.65, 0.7, 1.0), vec4(0.9, -0.9, 0.8, 1.3), vec4(0.0, 0.95, 0.5, 0.95));
    return points[index];
}
@fragment fn fragment() -> @location(0) vec4<f32> {
    return vec4(0.05, 0.08, 0.12, 1.0);
}
"#.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Benchmark caller scene"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: PassTargetKey::new(FORMAT)
            .with_depth_format(DEPTH)
            .with_depth_write(true)
            .depth_stencil(),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fragment"),
            compilation_options: Default::default(),
            targets: &[Some(FORMAT.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

pub fn check_glyphs(list: &DrawList) {
    assert!(
        !list.glyphs().is_empty(),
        "fixture did not extract any shaped text"
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a native wgpu adapter"]
fn failed_prepare_releases_the_ring_for_the_next_frame() {
    use fret_render::{Color, DrawCmd, Rect};

    let size = [32, 32];
    let mut gpu = Offscreen::new(size, true).unwrap();
    let mut frame = FrameOutput::default();
    let mut stages = FrameAllocations::default();
    for allocations in [None, Some(&mut stages)] {
        frame.list.clear();
        frame.list.push(DrawCmd::PopClip);
        assert!(matches!(
            gpu.try_render_frame(&frame, size, allocations),
            Err(OffscreenError::Render(RenderError::UnbalancedDrawList))
        ));
        frame.list.clear();
        frame.list.push_quad(
            Rect::new(0., 0., 16., 16.),
            Color::WHITE,
            Default::default(),
            1.,
            Default::default(),
        );
        assert_eq!(gpu.render_stamped(&frame).0.quad_instances, 1);
    }
    assert_eq!(
        gpu.profile_frame(&frame, size, &mut stages)
            .0
            .quad_instances,
        1
    );
}
